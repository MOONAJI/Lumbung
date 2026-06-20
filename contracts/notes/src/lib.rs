#![no_std]

//! Pinjaman mikro peer-to-peer untuk petani/UMKM di atas Stellar.
//!
//! Alur:
//! 1. Borrower membuat `loan_request` dengan mengunci `collateral_amount`
//!    dari `collateral_token` ke contract ini.
//! 2. Banyak lender bisa `fund_loan` (pool funding) dengan `loan_token`
//!    sampai `loan_amount` tercapai. Saat target tercapai, status berubah
//!    Funding -> Funded dan otomatis di-disburse ke borrower.
//! 3. Borrower `repay` sebagian/seluruh `total_due` (pokok + bunga flat)
//!    sebelum/saat jatuh tempo (`due_ledger`).
//! 4. Saat loan Repaid, tiap lender bisa `claim_repayment` untuk menarik
//!    bagian pokok+bunga sesuai proporsi kontribusinya. Collateral
//!    dikembalikan penuh ke borrower.
//! 5. Jika lewat `due_ledger` dan belum lunas, status -> Defaulted dan
//!    collateral didistribusikan ke lender (proporsional) lewat
//!    `claim_collateral`.
//!
//! Reputasi on-chain sederhana disimpan per-address (jumlah loan lunas
//! vs default) supaya bisa dipakai sebagai sinyal credit-score di
//! iterasi berikutnya (mis. mengurangi collateral ratio untuk borrower
//! dengan reputasi baik).

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env, Map,
};

// ---------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------

/// Basis points denominator (10000 = 100%).
const BPS_DENOM: i128 = 10_000;

// ---------------------------------------------------------------------
// Storage keys
// ---------------------------------------------------------------------

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Admin address (boleh set parameter global, opsional dipakai).
    Admin,
    /// Counter untuk loan id berikutnya.
    NextLoanId,
    /// Loan { loan_id: u64 } -> Loan
    Loan(u64),
    /// Daftar kontribusi lender untuk satu loan: (loan_id) -> Map<Address, i128>
    Contributions(u64),
    /// Reputasi peminjam: Address -> Reputation
    Reputation(Address),
    /// Apakah lender sudah claim repayment/collateral untuk loan tsb,
    /// supaya tidak bisa claim dua kali. (loan_id, lender) -> bool
    Claimed(u64, Address),
}

// ---------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------

#[contracttype]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoanStatus {
    /// Sedang menunggu lender memenuhi target pool.
    Funding,
    /// Target funding tercapai dan dana sudah dicairkan ke borrower.
    Funded,
    /// Sudah dilunasi penuh oleh borrower.
    Repaid,
    /// Lewat jatuh tempo dan belum lunas.
    Defaulted,
    /// Dibatalkan sebelum funding tercapai (borrower ambil lagi collateral).
    Cancelled,
}

#[contracttype]
#[derive(Clone)]
pub struct Loan {
    pub id: u64,
    pub borrower: Address,
    /// Token yang dipinjamkan (mis. USDC).
    pub loan_token: Address,
    /// Jumlah pokok yang diminta.
    pub loan_amount: i128,
    /// Total sudah terkumpul dari lender.
    pub funded_amount: i128,
    /// Bunga flat dalam basis points (mis. 500 = 5%) dari pokok,
    /// dikenakan sekali untuk seluruh tenor.
    pub interest_bps: u32,
    /// Token yang dipakai sebagai agunan.
    pub collateral_token: Address,
    /// Jumlah agunan yang dikunci borrower.
    pub collateral_amount: i128,
    /// Ledger sequence saat loan dibuat.
    pub created_ledger: u32,
    /// Batas ledger sequence funding harus selesai, kalau tidak bisa cancel.
    pub funding_deadline_ledger: u32,
    /// Batas ledger sequence pelunasan (jatuh tempo), dihitung saat funded.
    pub due_ledger: u32,
    /// Berapa lama (dalam ledger) tenor pinjaman dihitung sejak funded.
    pub tenor_ledgers: u32,
    /// Total yang sudah dibayar borrower (pokok + bunga).
    pub repaid_amount: i128,
    pub status: LoanStatus,
}

#[contracttype]
#[derive(Clone)]
pub struct Reputation {
    pub loans_repaid: u32,
    pub loans_defaulted: u32,
    pub total_borrowed: i128,
    pub total_repaid: i128,
}

// ---------------------------------------------------------------------
// Events
//
// NOTE: we use the classic `env.events().publish((topic,), data)` API
// instead of the newer `#[contractevent]` macro, because the latter is
// only available starting soroban-sdk 21.7.x and some toolchains/IDEs
// (e.g. soroban.studio) resolve an older 21.2.x version where the macro
// doesn't exist yet. This pattern works on every soroban-sdk 21.x release.
// ---------------------------------------------------------------------

#[contracttype]
#[derive(Clone)]
pub struct LoanRequested {
    pub loan_id: u64,
    pub borrower: Address,
    pub loan_amount: i128,
    pub collateral_amount: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct LoanFundedPartial {
    pub loan_id: u64,
    pub lender: Address,
    pub amount: i128,
    pub funded_amount: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct LoanDisbursed {
    pub loan_id: u64,
    pub borrower: Address,
    pub amount: i128,
    pub due_ledger: u32,
}

#[contracttype]
#[derive(Clone)]
pub struct LoanRepaid {
    pub loan_id: u64,
    pub amount: i128,
    pub fully_repaid: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct LoanDefaulted {
    pub loan_id: u64,
}

#[contracttype]
#[derive(Clone)]
pub struct LoanCancelled {
    pub loan_id: u64,
}

#[contracttype]
#[derive(Clone)]
pub struct RepaymentClaimed {
    pub loan_id: u64,
    pub lender: Address,
    pub amount: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct CollateralClaimed {
    pub loan_id: u64,
    pub lender: Address,
    pub amount: i128,
}

// ---------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    LoanNotFound = 3,
    InvalidAmount = 4,
    InvalidStatus = 5,
    FundingTargetExceeded = 6,
    FundingDeadlinePassed = 7,
    FundingDeadlineNotPassed = 8,
    NotBorrower = 9,
    LoanNotDue = 10,
    LoanAlreadyDue = 11,
    NothingToClaim = 12,
    AlreadyClaimed = 13,
    Unauthorized = 14,
    InvalidInterestRate = 15,
    InvalidTenor = 16,
}

// ---------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------

#[contract]
pub struct Lumbung;

#[contractimpl]
impl Lumbung {
    /// Inisialisasi contract. `admin` opsional dipakai untuk fungsi
    /// administratif di masa depan (tidak wajib untuk alur inti).
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::NextLoanId, &0u64);
        Ok(())
    }

    /// Borrower mengajukan pinjaman mikro dengan mengunci collateral.
    ///
    /// - `loan_amount`: jumlah pokok yang ingin dipinjam (dalam unit loan_token).
    /// - `interest_bps`: bunga flat untuk seluruh tenor, dalam basis points.
    /// - `collateral_amount`: jumlah agunan yang dikunci sekarang juga.
    /// - `funding_period_ledgers`: berapa lama (ledger) loan ini terbuka
    ///   untuk di-fund sebelum borrower bisa membatalkan.
    /// - `tenor_ledgers`: tenor pinjaman dihitung sejak dana cair (funded).
    ///
    /// Mengembalikan `loan_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_loan_request(
        env: Env,
        borrower: Address,
        loan_token: Address,
        loan_amount: i128,
        interest_bps: u32,
        collateral_token: Address,
        collateral_amount: i128,
        funding_period_ledgers: u32,
        tenor_ledgers: u32,
    ) -> Result<u64, Error> {
        borrower.require_auth();

        if loan_amount <= 0 || collateral_amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if interest_bps > BPS_DENOM as u32 {
            return Err(Error::InvalidInterestRate);
        }
        if tenor_ledgers == 0 {
            return Err(Error::InvalidTenor);
        }

        // Kunci collateral dari borrower ke contract ini.
        let collateral_client = token::Client::new(&env, &collateral_token);
        collateral_client.transfer(&borrower, &env.current_contract_address(), &collateral_amount);

        let loan_id = Self::next_loan_id(&env);
        let created_ledger = env.ledger().sequence();

        let loan = Loan {
            id: loan_id,
            borrower: borrower.clone(),
            loan_token,
            loan_amount,
            funded_amount: 0,
            interest_bps,
            collateral_token,
            collateral_amount,
            created_ledger,
            funding_deadline_ledger: created_ledger + funding_period_ledgers,
            due_ledger: 0, // diisi saat funded
            tenor_ledgers,
            repaid_amount: 0,
            status: LoanStatus::Funding,
        };

        env.storage().persistent().set(&DataKey::Loan(loan_id), &loan);
        env.storage()
            .persistent()
            .set(&DataKey::Contributions(loan_id), &Map::<Address, i128>::new(&env));

        env.events().publish(
            (symbol_short!("requested"), loan_id),
            LoanRequested {
                loan_id,
                borrower,
                loan_amount,
                collateral_amount,
            },
        );

        Ok(loan_id)
    }

    /// Lender berkontribusi dana ke pool loan tertentu. Bisa dipanggil
    /// oleh banyak address berbeda sampai `loan_amount` tercapai.
    /// Kelebihan kontribusi yang membuat pool melebihi target akan ditolak
    /// (caller harus mengirim sisa kuota yang tepat atau kurang).
    pub fn fund_loan(env: Env, lender: Address, loan_id: u64, amount: i128) -> Result<(), Error> {
        lender.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut loan = Self::get_loan(&env, loan_id)?;

        if loan.status != LoanStatus::Funding {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().sequence() > loan.funding_deadline_ledger {
            return Err(Error::FundingDeadlinePassed);
        }

        let remaining = loan.loan_amount - loan.funded_amount;
        if amount > remaining {
            return Err(Error::FundingTargetExceeded);
        }

        // Tarik dana dari lender ke contract.
        let loan_token_client = token::Client::new(&env, &loan.loan_token);
        loan_token_client.transfer(&lender, &env.current_contract_address(), &amount);

        // Catat kontribusi.
        let mut contributions: Map<Address, i128> = env
            .storage()
            .persistent()
            .get(&DataKey::Contributions(loan_id))
            .unwrap_or(Map::new(&env));
        let prev = contributions.get(lender.clone()).unwrap_or(0);
        contributions.set(lender.clone(), prev + amount);
        env.storage()
            .persistent()
            .set(&DataKey::Contributions(loan_id), &contributions);

        loan.funded_amount += amount;

        env.events().publish(
            (symbol_short!("funded"), loan_id),
            LoanFundedPartial {
                loan_id,
                lender: lender.clone(),
                amount,
                funded_amount: loan.funded_amount,
            },
        );

        // Jika target tercapai, langsung cairkan ke borrower.
        if loan.funded_amount >= loan.loan_amount {
            loan.status = LoanStatus::Funded;
            loan.due_ledger = env.ledger().sequence() + loan.tenor_ledgers;

            loan_token_client.transfer(
                &env.current_contract_address(),
                &loan.borrower,
                &loan.funded_amount,
            );

            // Update reputasi: total_borrowed bertambah.
            Self::touch_reputation(&env, &loan.borrower, |rep| {
                rep.total_borrowed += loan.funded_amount;
            });

            env.events().publish(
                (symbol_short!("disbursed"), loan_id),
                LoanDisbursed {
                    loan_id,
                    borrower: loan.borrower.clone(),
                    amount: loan.funded_amount,
                    due_ledger: loan.due_ledger,
                },
            );
        }

        env.storage().persistent().set(&DataKey::Loan(loan_id), &loan);
        Ok(())
    }

    /// Borrower membatalkan loan request jika funding deadline sudah lewat
    /// dan pool belum penuh. Dana lender yang sudah masuk dikembalikan,
    /// dan collateral dikembalikan ke borrower.
    pub fn cancel_loan(env: Env, loan_id: u64) -> Result<(), Error> {
        let mut loan = Self::get_loan(&env, loan_id)?;
        loan.borrower.require_auth();

        if loan.status != LoanStatus::Funding {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().sequence() <= loan.funding_deadline_ledger {
            return Err(Error::FundingDeadlineNotPassed);
        }

        // Refund tiap lender yang sudah kontribusi.
        let contributions: Map<Address, i128> = env
            .storage()
            .persistent()
            .get(&DataKey::Contributions(loan_id))
            .unwrap_or(Map::new(&env));
        let loan_token_client = token::Client::new(&env, &loan.loan_token);
        for (lender, amount) in contributions.iter() {
            if amount > 0 {
                loan_token_client.transfer(&env.current_contract_address(), &lender, &amount);
            }
        }

        // Kembalikan collateral ke borrower.
        let collateral_client = token::Client::new(&env, &loan.collateral_token);
        collateral_client.transfer(
            &env.current_contract_address(),
            &loan.borrower,
            &loan.collateral_amount,
        );

        loan.status = LoanStatus::Cancelled;
        env.storage().persistent().set(&DataKey::Loan(loan_id), &loan);

        env.events()
            .publish((symbol_short!("cancelled"), loan_id), LoanCancelled { loan_id });
        Ok(())
    }

    /// Borrower membayar sebagian/seluruh total kewajiban (pokok + bunga).
    /// Bisa dipanggil berkali-kali (cicilan) sebelum due_ledger.
    pub fn repay(env: Env, loan_id: u64, amount: i128) -> Result<(), Error> {
        let mut loan = Self::get_loan(&env, loan_id)?;
        loan.borrower.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if loan.status != LoanStatus::Funded {
            return Err(Error::InvalidStatus);
        }

        let total_due = Self::total_due(&loan);
        let remaining_due = total_due - loan.repaid_amount;
        if remaining_due <= 0 {
            return Err(Error::InvalidStatus);
        }

        let pay_amount = if amount > remaining_due { remaining_due } else { amount };

        let loan_token_client = token::Client::new(&env, &loan.loan_token);
        loan_token_client.transfer(&loan.borrower, &env.current_contract_address(), &pay_amount);

        loan.repaid_amount += pay_amount;
        let fully_repaid = loan.repaid_amount >= total_due;

        if fully_repaid {
            loan.status = LoanStatus::Repaid;

            // Kembalikan collateral penuh ke borrower.
            let collateral_client = token::Client::new(&env, &loan.collateral_token);
            collateral_client.transfer(
                &env.current_contract_address(),
                &loan.borrower,
                &loan.collateral_amount,
            );

            // Update reputasi positif.
            Self::touch_reputation(&env, &loan.borrower, |rep| {
                rep.loans_repaid += 1;
                rep.total_repaid += loan.repaid_amount;
            });
        }

        env.events().publish(
            (symbol_short!("repaid"), loan_id),
            LoanRepaid {
                loan_id,
                amount: pay_amount,
                fully_repaid,
            },
        );

        env.storage().persistent().set(&DataKey::Loan(loan_id), &loan);
        Ok(())
    }

    /// Siapa saja bisa memicu pengecekan default setelah due_ledger lewat
    /// dan loan belum lunas. Menandai status Defaulted sehingga lender
    /// bisa claim collateral secara proporsional.
    pub fn mark_default(env: Env, loan_id: u64) -> Result<(), Error> {
        let mut loan = Self::get_loan(&env, loan_id)?;

        if loan.status != LoanStatus::Funded {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().sequence() <= loan.due_ledger {
            return Err(Error::LoanNotDue);
        }

        loan.status = LoanStatus::Defaulted;
        env.storage().persistent().set(&DataKey::Loan(loan_id), &loan);

        Self::touch_reputation(&env, &loan.borrower, |rep| {
            rep.loans_defaulted += 1;
        });

        env.events()
            .publish((symbol_short!("defaulted"), loan_id), LoanDefaulted { loan_id });
        Ok(())
    }

    /// Lender menarik bagian repayment (pokok + bunga) sesuai proporsi
    /// kontribusinya, setelah loan berstatus Repaid.
    pub fn claim_repayment(env: Env, loan_id: u64, lender: Address) -> Result<i128, Error> {
        lender.require_auth();

        let loan = Self::get_loan(&env, loan_id)?;
        if loan.status != LoanStatus::Repaid {
            return Err(Error::InvalidStatus);
        }

        let claimed_key = DataKey::Claimed(loan_id, lender.clone());
        if env.storage().persistent().has(&claimed_key) {
            return Err(Error::AlreadyClaimed);
        }

        let contributions: Map<Address, i128> = env
            .storage()
            .persistent()
            .get(&DataKey::Contributions(loan_id))
            .unwrap_or(Map::new(&env));
        let contributed = contributions.get(lender.clone()).unwrap_or(0);
        if contributed <= 0 {
            return Err(Error::NothingToClaim);
        }

        // Bagian proporsional dari total yang sudah dibayar borrower
        // (pokok + bunga), berdasarkan kontribusi terhadap funded_amount.
        let payout = (loan.repaid_amount * contributed) / loan.funded_amount;
        if payout <= 0 {
            return Err(Error::NothingToClaim);
        }

        let loan_token_client = token::Client::new(&env, &loan.loan_token);
        loan_token_client.transfer(&env.current_contract_address(), &lender, &payout);

        env.storage().persistent().set(&claimed_key, &true);

        env.events().publish(
            (symbol_short!("rpaycl"), loan_id),
            RepaymentClaimed {
                loan_id,
                lender: lender.clone(),
                amount: payout,
            },
        );

        Ok(payout)
    }

    /// Lender menarik bagian collateral secara proporsional setelah loan
    /// berstatus Defaulted.
    pub fn claim_collateral(env: Env, loan_id: u64, lender: Address) -> Result<i128, Error> {
        lender.require_auth();

        let loan = Self::get_loan(&env, loan_id)?;
        if loan.status != LoanStatus::Defaulted {
            return Err(Error::InvalidStatus);
        }

        let claimed_key = DataKey::Claimed(loan_id, lender.clone());
        if env.storage().persistent().has(&claimed_key) {
            return Err(Error::AlreadyClaimed);
        }

        let contributions: Map<Address, i128> = env
            .storage()
            .persistent()
            .get(&DataKey::Contributions(loan_id))
            .unwrap_or(Map::new(&env));
        let contributed = contributions.get(lender.clone()).unwrap_or(0);
        if contributed <= 0 {
            return Err(Error::NothingToClaim);
        }

        // Bagian proporsional dari collateral, dikurangi yang sudah
        // dianggap "dikembalikan" lewat sebagian repayment (jika ada
        // cicilan sebelum default). Untuk simplicity, collateral dibagi
        // proporsional terhadap kontribusi funded_amount.
        let collateral_payout = (loan.collateral_amount * contributed) / loan.funded_amount;
        if collateral_payout <= 0 {
            return Err(Error::NothingToClaim);
        }

        let collateral_client = token::Client::new(&env, &loan.collateral_token);
        collateral_client.transfer(&env.current_contract_address(), &lender, &collateral_payout);

        env.storage().persistent().set(&claimed_key, &true);

        env.events().publish(
            (symbol_short!("colcl"), loan_id),
            CollateralClaimed {
                loan_id,
                lender: lender.clone(),
                amount: collateral_payout,
            },
        );

        Ok(collateral_payout)
    }

    // ----------------------------- Views -----------------------------

    pub fn get_loan_view(env: Env, loan_id: u64) -> Result<Loan, Error> {
        Self::get_loan(&env, loan_id)
    }

    pub fn get_contribution(env: Env, loan_id: u64, lender: Address) -> i128 {
        let contributions: Map<Address, i128> = env
            .storage()
            .persistent()
            .get(&DataKey::Contributions(loan_id))
            .unwrap_or(Map::new(&env));
        contributions.get(lender).unwrap_or(0)
    }

    pub fn get_reputation(env: Env, who: Address) -> Reputation {
        env.storage()
            .persistent()
            .get(&DataKey::Reputation(who))
            .unwrap_or(Reputation {
                loans_repaid: 0,
                loans_defaulted: 0,
                total_borrowed: 0,
                total_repaid: 0,
            })
    }

    /// Total kewajiban (pokok + bunga flat) untuk sebuah loan.
    pub fn get_total_due(env: Env, loan_id: u64) -> Result<i128, Error> {
        let loan = Self::get_loan(&env, loan_id)?;
        Ok(Self::total_due(&loan))
    }

    // ----------------------------- Internal -----------------------------

    fn next_loan_id(env: &Env) -> u64 {
        let id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextLoanId)
            .unwrap_or(0);
        env.storage().instance().set(&DataKey::NextLoanId, &(id + 1));
        id
    }

    fn get_loan(env: &Env, loan_id: u64) -> Result<Loan, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Loan(loan_id))
            .ok_or(Error::LoanNotFound)
    }

    fn total_due(loan: &Loan) -> i128 {
        let interest = (loan.funded_amount * loan.interest_bps as i128) / BPS_DENOM;
        loan.funded_amount + interest
    }

    fn touch_reputation<F: FnOnce(&mut Reputation)>(env: &Env, who: &Address, f: F) {
        let key = DataKey::Reputation(who.clone());
        let mut rep: Reputation = env.storage().persistent().get(&key).unwrap_or(Reputation {
            loans_repaid: 0,
            loans_defaulted: 0,
            total_borrowed: 0,
            total_repaid: 0,
        });
        f(&mut rep);
        env.storage().persistent().set(&key, &rep);
    }
}

#[cfg(test)]
mod test;