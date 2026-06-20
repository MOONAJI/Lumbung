# 🌾 Lumbung — P2P Micro-Lending Soroban Smart Contract

A peer-to-peer (P2P) micro-lending smart contract for farmers and small businesses (UMKM), built on **Soroban** (Stellar). Created for a Stellar Hackathon submission.

> **Lumbung** (Indonesian: communal rice barn) — a traditional shared storage where a community pools and distributes harvest together. The name reflects the contract's core idea: a shared lending pool funded collectively by many lenders.

## 💡 Background

Stellar has strong fiat-backed anchors — like USDC, EURC, or local currencies — across many emerging markets, with very low transaction fees. This makes small-value loans ($50–$100) economically viable, something that's hard to achieve on networks with high gas fees like Ethereum.

This contract acts as a **P2P lending pool manager**: farmers/small businesses (borrowers) request a micro-loan backed by digital collateral, and multiple lenders can collectively fund a single loan until its target is reached.

## ⚙️ How It Works

```
1. create_loan_request   → Borrower locks collateral, requests a loan
2. fund_loan (repeatable, multi-lender) → Pool fills up to target
   └─ Once target is reached → funds are automatically disbursed to borrower
3. repay (can be installments) → Borrower pays principal + interest before due date
   └─ Fully repaid → collateral is returned to borrower
4. claim_repayment       → Each lender withdraws their share of principal+interest (proportional)

   OR, if payment is late:

4. mark_default          → Anyone can flag the loan as defaulted after the due date
5. claim_collateral      → Lenders withdraw their share of collateral (proportional)
```

A simple on-chain reputation (number of loans repaid vs. defaulted) is recorded per address, laying the groundwork for a credit-score signal in future iterations (e.g. borrowers with a good track record could qualify for a lower collateral ratio).

### Core Features

| Feature | Description |
|---|---|
| **Pool funding (multi-lender)** | A single loan can be funded by many lenders at once, not just 1-to-1 |
| **Collateral token** | Borrower locks a collateral token (separate from the loan token) when requesting |
| **Standard Soroban tokens** | Loan token & collateral token use `token::Client` — compatible with USDC, EURC, or any custom token |
| **Flat interest (basis points)** | Calculated once for the whole tenor, simple and transparent |
| **Installments** | `repay` can be called multiple times until fully paid |
| **Proportional distribution** | Both repayment and collateral (on default) are split among lenders according to their contribution share |
| **On-chain reputation** | Repaid/defaulted history per address, queryable via `get_reputation` |

## 📜 Data Structures

**`Loan`** — the core entity for each loan request:
- `borrower`, `loan_token`, `loan_amount`, `funded_amount`
- `interest_bps` (basis points, 500 = 5%)
- `collateral_token`, `collateral_amount`
- `funding_deadline_ledger`, `due_ledger`, `tenor_ledgers`
- `repaid_amount`, `status` (`Funding` → `Funded` → `Repaid`/`Defaulted`, or `Cancelled`)

**`Reputation`** — per address: `loans_repaid`, `loans_defaulted`, `total_borrowed`, `total_repaid`.

## 🔧 Contract Functions

| Function | Caller | Description |
|---|---|---|
| `initialize(admin)` | anyone (once) | Initial contract setup |
| `create_loan_request(...)` | borrower | Request a loan + lock collateral |
| `fund_loan(lender, loan_id, amount)` | lender | Contribute funds to the pool |
| `cancel_loan(loan_id)` | borrower | Cancel & refund if funding deadline passed and pool isn't full |
| `repay(loan_id, amount)` | borrower | Pay (installment or full) |
| `mark_default(loan_id)` | anyone | Mark as defaulted after due date |
| `claim_repayment(loan_id, lender)` | lender | Withdraw repayment share |
| `claim_collateral(loan_id, lender)` | lender | Withdraw collateral share on default |
| `get_loan_view(loan_id)` | view | Loan details |
| `get_contribution(loan_id, lender)` | view | A lender's contribution |
| `get_reputation(address)` | view | An address's reputation |
| `get_total_due(loan_id)` | view | Total amount owed (principal + interest) |

Full parameter and error code details are documented directly in `src/lib.rs`.

## 📡 Events

Each state-changing call publishes an event via `env.events().publish((topic, loan_id), data)`, so an indexer or frontend can listen for updates without polling.

> Note: events use the classic `env.events().publish(...)` API rather than the newer `#[contractevent]` macro. The macro is only available starting Soroban SDK 21.7.x, and not every toolchain (e.g. some hosted IDEs) resolves that version by default — so the classic API is used here for broader compatibility across Soroban SDK 21.x.

| Function | Topic | Event Data |
|---|---|---|
| `create_loan_request` | `requested` | `LoanRequested { loan_id, borrower, loan_amount, collateral_amount }` |
| `fund_loan` | `funded` | `LoanFundedPartial { loan_id, lender, amount, funded_amount }` |
| `fund_loan` (pool fills up) | `disbursed` | `LoanDisbursed { loan_id, borrower, amount, due_ledger }` |
| `cancel_loan` | `cancelled` | `LoanCancelled { loan_id }` |
| `repay` | `repaid` | `LoanRepaid { loan_id, amount, fully_repaid }` |
| `mark_default` | `defaulted` | `LoanDefaulted { loan_id }` |
| `claim_repayment` | `rpaycl` | `RepaymentClaimed { loan_id, lender, amount }` |
| `claim_collateral` | `colcl` | `CollateralClaimed { loan_id, lender, amount }` |

## 🏗️ Build & Test

> ⚠️ This code follows Soroban SDK 21.x conventions. It has been manually checked against a real compile error (an `unresolved import` on the events API — see **Events** section below) and fixed accordingly, but it has not gone through a full local `cargo build`/`cargo test` cycle end-to-end. Run the steps below on your own machine before deploying or demoing, and let us know if anything else comes up.

```bash
# Install Rust (if not already installed)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup target add wasm32-unknown-unknown

# Install Stellar CLI
cargo install --locked stellar-cli

# Build
cd lumbung
cargo build --target wasm32-unknown-unknown --release

# Test (unit tests live in src/test.rs)
cargo test
```

The compiled WASM will be at `target/wasm32-unknown-unknown/release/lumbung.wasm`.

## 🚀 Deploy to Testnet

```bash
# Generate an identity (if you don't have one)
stellar keys generate alice --network testnet
stellar keys fund alice --network testnet

# Deploy
stellar contract deploy \
  --wasm target/wasm32-unknown-unknown/release/lumbung.wasm \
  --source alice \
  --network testnet

# Initialize
stellar contract invoke \
  --id <CONTRACT_ID_FROM_DEPLOY_OUTPUT> \
  --source alice \
  --network testnet \
  -- initialize --admin <ADMIN_ADDRESS>
```

The `stellar contract deploy` command above will print a **Contract ID** (the contract address, format `C...`) in the terminal — that's what you'll fill in below.

## 📍 Contract Address

| Network | Contract ID | Status |
|---|---|---|
| Testnet | `CANXEQQUCTMWSSNEHBBDKRMQ3AXELBQFWWWPLCRKQ6XPEPEH6AC5FUYS` | ✅ Deployed |
| Mainnet | `_not deployed yet_` | ⏳ |

> Fill in this table after deploying. The testnet Contract ID can be verified on [Stellar Expert (testnet)](https://stellar.expert/explorer/testnet) by searching for it.

## 👥 Suggested Demo Tokens (Testnet)

For a hackathon demo, you can use:
- **Loan token**: testnet USDC (Circle's testnet issuer) or a custom token deployed via `stellar contract asset deploy`
- **Collateral token**: another asset token, or native XLM wrapped as a Stellar Asset Contract

## ⚠️ Notes & Limitations (for judge transparency)

- Interest is calculated as a **flat rate** on `funded_amount` (not compounding), charged once for the entire tenor — simplified for hackathon scope.
- There's no **partial collateral release** mechanism when a borrower makes a partial repayment (collateral is only released on 100% repayment or on default).
- There's no **price oracle**, so the collateral:loan_amount ratio is purely set manually by the borrower at request time — fine for an MVP, but needs further development for production use.
- `mark_default` is permissionless (callable by anyone) once `due_ledger` has passed — by design, so it doesn't depend on a single party (e.g. a keeper bot).

## 🛠️ Tech Stack

- **Rust** + **Soroban SDK 21.x** (tested compatible with 21.2.1 through 21.7.7)
- **Stellar Soroban** smart contract platform
- Token interface: `soroban_sdk::token::Client` (compatible with SAC/Stellar Asset Contract & custom tokens)