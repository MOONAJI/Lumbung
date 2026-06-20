#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::Env;

/// Helper untuk deploy token contract standar Soroban (stellar_asset
/// example token) dipakai sebagai loan_token / collateral_token di test.
fn create_token_contract<'a>(
    env: &Env,
    admin: &Address,
) -> (Address, token::StellarAssetClient<'a>, token::Client<'a>) {
    let sac = env.register_stellar_asset_contract_v2(admin.clone());
    let address = sac.address();
    let asset_client = token::StellarAssetClient::new(env, &address);
    let client = token::Client::new(env, &address);
    (address, asset_client, client)
}

fn setup<'a>() -> (
    Env,
    LumbungClient<'a>,
    Address, // loan token address
    token::StellarAssetClient<'a>,
    token::Client<'a>,
    Address, // collateral token address
    token::StellarAssetClient<'a>,
    token::Client<'a>,
) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(1000);

    let token_admin = Address::generate(&env);
    let (loan_token_addr, loan_asset_client, loan_token_client) =
        create_token_contract(&env, &token_admin);
    let (collateral_token_addr, collateral_asset_client, collateral_token_client) =
        create_token_contract(&env, &token_admin);

    let contract_id = env.register(Lumbung, ());
    let client = LumbungClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.initialize(&admin);

    (
        env,
        client,
        loan_token_addr,
        loan_asset_client,
        loan_token_client,
        collateral_token_addr,
        collateral_asset_client,
        collateral_token_client,
    )
}

#[test]
fn test_full_happy_path_multi_lender_repay() {
    let (
        env,
        client,
        loan_token_addr,
        loan_asset_client,
        loan_token_client,
        collateral_token_addr,
        collateral_asset_client,
        collateral_token_client,
    ) = setup();

    let borrower = Address::generate(&env);
    let lender_a = Address::generate(&env);
    let lender_b = Address::generate(&env);

    // Mint collateral ke borrower, mint loan token ke lenders.
    collateral_asset_client.mint(&borrower, &200);
    loan_asset_client.mint(&lender_a, &60);
    loan_asset_client.mint(&lender_b, &40);

    // Borrower request loan: pinjam 100, bunga 5%, collateral 150,
    // funding window 100 ledger, tenor 500 ledger.
    let loan_id = client.create_loan_request(
        &borrower,
        &loan_token_addr,
        &100i128,
        &500u32, // 5% bps
        &collateral_token_addr,
        &150i128,
        &100u32,
        &500u32,
    );

    assert_eq!(collateral_token_client.balance(&borrower), 50); // 200 - 150 locked
    assert_eq!(collateral_token_client.balance(&client.address), 150);

    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Funding);
    assert_eq!(loan.funded_amount, 0);

    // Dua lender mengisi pool sampai penuh (60 + 40 = 100).
    client.fund_loan(&lender_a, &loan_id, &60i128);
    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Funding);
    assert_eq!(loan.funded_amount, 60);

    client.fund_loan(&lender_b, &loan_id, &40i128);
    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Funded);
    assert_eq!(loan.funded_amount, 100);
    assert_eq!(loan.due_ledger, 1000 + 500);

    // Borrower menerima dana pinjaman.
    assert_eq!(loan_token_client.balance(&borrower), 100);

    // Total due = 100 + 5% = 105.
    let total_due = client.get_total_due(&loan_id);
    assert_eq!(total_due, 105);

    // Borrower bayar penuh.
    loan_asset_client.mint(&borrower, &5); // cukupkan dana utk bunga
    client.repay(&loan_id, &105i128);

    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Repaid);
    assert_eq!(loan.repaid_amount, 105);

    // Collateral kembali penuh ke borrower.
    assert_eq!(collateral_token_client.balance(&borrower), 200);
    assert_eq!(collateral_token_client.balance(&client.address), 0);

    // Lender claim proporsional: A kontribusi 60/100 -> 60% dari 105 = 63
    // B kontribusi 40/100 -> 40% dari 105 = 42
    let payout_a = client.claim_repayment(&loan_id, &lender_a);
    let payout_b = client.claim_repayment(&loan_id, &lender_b);
    assert_eq!(payout_a, 63);
    assert_eq!(payout_b, 42);
    assert_eq!(payout_a + payout_b, 105);

    assert_eq!(loan_token_client.balance(&lender_a), 0 + 63); // mint 60 dipakai fund, balance now 63
    assert_eq!(loan_token_client.balance(&lender_b), 0 + 42);

    // Reputasi borrower terupdate.
    let rep = client.get_reputation(&borrower);
    assert_eq!(rep.loans_repaid, 1);
    assert_eq!(rep.loans_defaulted, 0);
    assert_eq!(rep.total_borrowed, 100);
    assert_eq!(rep.total_repaid, 105);
}

#[test]
fn test_default_flow_collateral_distribution() {
    let (
        env,
        client,
        loan_token_addr,
        loan_asset_client,
        loan_token_client,
        collateral_token_addr,
        collateral_asset_client,
        collateral_token_client,
    ) = setup();

    let borrower = Address::generate(&env);
    let lender = Address::generate(&env);

    collateral_asset_client.mint(&borrower, &150);
    loan_asset_client.mint(&lender, &100);

    let loan_id = client.create_loan_request(
        &borrower,
        &loan_token_addr,
        &100i128,
        &0u32, // tanpa bunga biar simpel
        &collateral_token_addr,
        &150i128,
        &50u32,
        &200u32,
    );

    client.fund_loan(&lender, &loan_id, &100i128);
    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Funded);
    assert_eq!(loan_token_client.balance(&borrower), 100);

    // Lewati due_ledger tanpa repayment.
    env.ledger().set_sequence_number(loan.due_ledger + 1);

    client.mark_default(&loan_id);
    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Defaulted);

    // Lender claim collateral: kontribusi 100/100 -> 100% dari 150.
    let payout = client.claim_collateral(&loan_id, &lender);
    assert_eq!(payout, 150);
    assert_eq!(collateral_token_client.balance(&lender), 150);
    assert_eq!(collateral_token_client.balance(&client.address), 0);

    let rep = client.get_reputation(&borrower);
    assert_eq!(rep.loans_defaulted, 1);
}

#[test]
fn test_cancel_loan_after_deadline_refunds_partial_lenders() {
    let (
        env,
        client,
        loan_token_addr,
        loan_asset_client,
        loan_token_client,
        collateral_token_addr,
        collateral_asset_client,
        collateral_token_client,
    ) = setup();

    let borrower = Address::generate(&env);
    let lender = Address::generate(&env);

    collateral_asset_client.mint(&borrower, &150);
    loan_asset_client.mint(&lender, &30);

    let loan_id = client.create_loan_request(
        &borrower,
        &loan_token_addr,
        &100i128,
        &0u32,
        &collateral_token_addr,
        &150i128,
        &50u32,
        &200u32,
    );

    client.fund_loan(&lender, &loan_id, &30i128);

    // Lewati funding deadline tanpa pool penuh.
    env.ledger().set_sequence_number(1000 + 51);
    client.cancel_loan(&loan_id);

    let loan = client.get_loan_view(&loan_id);
    assert_eq!(loan.status, LoanStatus::Cancelled);

    // Lender direfund penuh.
    assert_eq!(loan_token_client.balance(&lender), 30);
    // Borrower dapat collateral kembali.
    assert_eq!(collateral_token_client.balance(&borrower), 150);
}

#[test]
fn test_funding_cannot_exceed_target() {
    let (_env, client, loan_token_addr, loan_asset_client, _ltc, collateral_token_addr, collateral_asset_client, _ctc) =
        setup();

    let env = &_env;
    let borrower = Address::generate(env);
    let lender = Address::generate(env);

    collateral_asset_client.mint(&borrower, &150);
    loan_asset_client.mint(&lender, &200);

    let loan_id = client.create_loan_request(
        &borrower,
        &loan_token_addr,
        &100i128,
        &0u32,
        &collateral_token_addr,
        &150i128,
        &50u32,
        &200u32,
    );

    let result = client.try_fund_loan(&lender, &loan_id, &150i128);
    assert!(result.is_err());
}