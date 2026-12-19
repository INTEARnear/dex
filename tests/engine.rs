use crate::common::*;

use intear_dex::oracle::{
    GAS_FOR_AFTER_ORACLE_OPERATIONS, MAX_ORACLE_REQUEST_BYTES, MAX_ORACLE_RESPONSE_BYTES,
};
use intear_dex::protocol_fees::GAS_FOR_PROTOCOL_FEE_SWAP;
use intear_dex_common::{AssetId, DexId, FeeFraction, SwapRequestAmount, TokenAmount};
use intear_dex_types::{
    AccountOrDexId, DexCallAfterDeploy, IntearDexEvent, Operation, OracleFeeSwap,
    ProtocolFeeOracleRequest, ProtocolFeeRoute, ProtocolFeeSwap, QuoteImprovementFee,
    StakingContract, SwapAdvancedMode, SwapOperationAmount, SwapOption, WithdrawAmount,
};
use near_contract_standards::storage_management::{StorageBalance, StorageBalanceBounds};
use near_crypto::{KeyType, SecretKey};
use near_jsonrpc_client::errors::{JsonRpcError, JsonRpcServerError};
use near_jsonrpc_client::methods;
use near_jsonrpc_primitives::types::query::{QueryResponseKind, RpcQueryError};
use near_primitives::types::{BlockReference, Finality};
use near_primitives::views::{AccessKeyPermissionView, AccessKeyView, QueryRequest};
use near_sdk::json_types::Base58CryptoHash;
use near_sdk::serde_json::json;
use near_sdk::{
    AccountId, Gas, NearToken,
    base64::{Engine, prelude::BASE64_STANDARD},
    json_types::{Base64VecU8, U128},
    near,
};
use near_workspaces::network::Sandbox;
use near_workspaces::operations::{Function, TransactionStatus};
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::{Contract, Worker};
use std::collections::HashMap;
use std::time::Duration;
use test_dex_types::{
    AddLiquidityArgs, AssetWithBalance, CreatePoolArgs, CreatePoolResponse, PoolId,
    RemoveLiquidityArgs, SimplePool, SwapMessage,
};

#[tokio::test]
async fn test_minimal_flow() {
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(20);
    let transfer_amount = 1000u128;
    let swap_amount = 10u128;

    let TestContext {
        sandbox,
        dex_engine_contract,
        deployer,
        ..
    } = setup_test_environment().await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: dex_id_string.clone(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "new",
            "args": BASE64_STANDARD.encode([]),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let initial_near_balance = near_balance_after_refunds(&sandbox, &deployer).await;
    let mut total_near_burnt = NearToken::from_yoctonear(0);
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        None,
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near],
            "for": AccountOrDexId::Account(deployer.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);

    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(initial_near_deposit)
            .saturating_sub(total_near_burnt)
            .saturating_sub(NearToken::from_yoctonear(1)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near],
            "for": AccountOrDexId::Dex(dex_id.clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(0)),
    )
    .await
    .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "transfer_asset")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "to": AccountOrDexId::Dex(dex_id.clone()),
            "asset_id": AssetId::Near,
            "amount": U128(transfer_amount),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear() - transfer_amount)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(transfer_amount)),
    )
    .await
    .unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(transfer_amount)),
    )
    .await
    .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Same).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Near,
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    let result: (U128, U128) = result.json().unwrap();
    assert_eq!(result, (U128(swap_amount), U128(swap_amount)));
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(transfer_amount)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_storage_actions() {
    let storage_deposit_amount = NearToken::from_near(1);
    let min_storage_bound = NearToken::from_millinear(5);

    let TestContext {
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;

    let storage_bounds = dex_engine_contract
        .view("storage_balance_bounds")
        .args_json(json!({}))
        .await
        .unwrap()
        .json::<StorageBalanceBounds>()
        .unwrap();
    assert_eq!(storage_bounds.min, min_storage_bound);
    assert!(storage_bounds.max.is_none());

    let storage_balance_before = dex_engine_contract
        .view("storage_balance_of")
        .args_json(json!({ "account_id": user1.id() }))
        .await
        .unwrap()
        .json::<Option<StorageBalance>>()
        .unwrap();
    assert!(storage_balance_before.is_none());

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({
            "account_id": user1.id(),
            "registration_only": true,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let deposited_balance = result.json::<StorageBalance>().unwrap();
    assert_eq!(deposited_balance.total, storage_bounds.min);
    assert!(deposited_balance.available < deposited_balance.total);
    assert!(deposited_balance.available > NearToken::from_yoctonear(0));

    let storage_balance_after_deposit = dex_engine_contract
        .view("storage_balance_of")
        .args_json(json!({ "account_id": user1.id() }))
        .await
        .unwrap()
        .json::<Option<StorageBalance>>()
        .unwrap()
        .unwrap();
    assert_eq!(storage_balance_after_deposit.total, deposited_balance.total);
    assert_eq!(
        storage_balance_after_deposit.available,
        deposited_balance.available
    );

    let result = user1
        .call(dex_engine_contract.id(), "storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "amount": deposited_balance.available,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let balance_after_withdraw = result.json::<StorageBalance>().unwrap();
    assert_eq!(
        balance_after_withdraw.available,
        NearToken::from_yoctonear(0)
    );
}

#[tokio::test]
async fn test_register_no_assets() {
    let TestContext {
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(NearToken::from_millinear(10))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let expected_error = "No assets to register";
    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": Vec::<AssetId>::new(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains(expected_error),
        "Expected \"{expected_error}\", got {result:#?}"
    );

    let result = user1
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": vec![Operation::RegisterAssets {
                asset_ids: Vec::new(),
                r#for: Some(AccountOrDexId::Account(user1.id().clone())),
            }],
        }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains(expected_error),
        "Expected \"{expected_error}\", got {result:#?}"
    );
}

#[tokio::test]
async fn test_dex_storage_actions() {
    let min_storage_bound = NearToken::from_millinear(5);

    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ..
    } = setup_test_environment().await;

    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    let storage_bounds = dex_engine_contract
        .view("dex_storage_balance_bounds")
        .args_json(json!({}))
        .await
        .unwrap()
        .json::<StorageBalanceBounds>()
        .unwrap();
    assert_eq!(storage_bounds.min, min_storage_bound);
    assert!(storage_bounds.max.is_none());

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "registration_only": true,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let deposited_balance = result.json::<StorageBalance>().unwrap();
    assert_eq!(deposited_balance.total, storage_bounds.min);
    assert!(deposited_balance.available < deposited_balance.total);
    assert!(deposited_balance.available > NearToken::from_yoctonear(0));

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "amount": deposited_balance.available,
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());

    let storage_balance_after_deposit = dex_engine_contract
        .view("dex_storage_balance_of")
        .args_json(json!({ "dex_id": dex_id.clone() }))
        .await
        .unwrap()
        .json::<Option<StorageBalance>>()
        .unwrap()
        .unwrap();
    assert_eq!(
        storage_balance_after_deposit.available,
        deposited_balance.available
    );
    assert!(storage_balance_after_deposit.available > NearToken::from_yoctonear(0));

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "amount": storage_balance_after_deposit.available,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let balance_after_withdraw = result.json::<StorageBalance>().unwrap();
    assert_eq!(
        balance_after_withdraw.available,
        NearToken::from_yoctonear(0)
    );

    let storage_balance_after_withdraw = dex_engine_contract
        .view("dex_storage_balance_of")
        .args_json(json!({ "dex_id": dex_id }))
        .await
        .unwrap()
        .json::<Option<StorageBalance>>()
        .unwrap()
        .unwrap();
    assert_eq!(
        storage_balance_after_withdraw.available,
        balance_after_withdraw.available
    );
}

#[tokio::test]
async fn test_withdraw_failures() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(1);
    let initial_near_deposit = NearToken::from_near(2);
    let ft_deposit_amount = 1_000_000_000u128;
    let ft_withdraw_attempt = 100_000_000u128;
    let near_withdraw_amount = NearToken::from_near(1);

    let TestContext {
        dex_engine_contract,
        ft1,
        user1,
        user2,
        deployer,
        ..
    } = setup_test_environment().await;
    let nonexistent_account: AccountId = "nonexistent.test.near".parse().unwrap();

    ft_storage_deposit(&ft1, &user1).await;

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;

    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft1.id().clone()),
            "amount": WithdrawAmount::Exact(TokenAmount::new(ft_withdraw_attempt)),
            "withdraw_to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(!result.json::<bool>().unwrap());
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": WithdrawAmount::Exact(TokenAmount::new(near_withdraw_amount.as_yoctonear())),
            "withdraw_to": nonexistent_account,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(!result.json::<bool>().unwrap());
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();

    // A failed withdrawal goes to the recipient's balance instead, if it registered the asset
    let result = user2
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user2
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user2.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft1.id().clone()),
            "amount": WithdrawAmount::Exact(TokenAmount::new(ft_withdraw_attempt)),
            "withdraw_to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(!result.json::<bool>().unwrap());
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount - ft_withdraw_attempt)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user2.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_withdraw_attempt)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_total_in_custody_consistency() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(1);
    let initial_near_deposit = NearToken::from_near(2);
    let ft_deposit_amount = 1_000_000_000u128;
    let ft_withdraw_attempt = 100_000_000u128;
    let near_withdraw_amount = NearToken::from_near(1);
    let ft_successful_withdraw = 500_000_000u128;

    let TestContext {
        dex_engine_contract,
        ft1: ft,
        user1,
        user2,
        deployer,
        ..
    } = setup_test_environment().await;

    ft_storage_deposit(&ft, &user1).await;

    let result = deployer
        .call(ft.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft.id().clone())],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    assert_total_in_custody(&dex_engine_contract, AssetId::Near, Some(U128(0)))
        .await
        .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(0)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft, &user1, dex_engine_contract.id()).await;

    let result = user1
        .call(ft.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();
    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "amount": WithdrawAmount::Exact(TokenAmount::new(ft_withdraw_attempt)),
            "withdraw_to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(!result.json::<bool>().unwrap());
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": WithdrawAmount::Exact(TokenAmount::new(near_withdraw_amount.as_yoctonear())),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(result.json::<bool>().unwrap());

    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "amount": WithdrawAmount::Exact(TokenAmount::new(ft_successful_withdraw)),
            "withdraw_to": user1.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(result.json::<bool>().unwrap());

    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(near_withdraw_amount.as_yoctonear())),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(near_withdraw_amount.as_yoctonear())),
    )
    .await
    .unwrap();

    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_successful_withdraw)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft.id().clone()),
        Some(U128(ft_successful_withdraw)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_execute_operations() {
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(3);
    let transfer_amount = NearToken::from_millinear(1);
    let withdraw_amount = NearToken::from_millinear(2);
    let swap_amount = NearToken::from_millinear(1);

    let TestContext {
        deployer,
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: user1.id().clone(),
        id: dex_id_string.clone(),
    };

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let operations = vec![
        Operation::RegisterAssets {
            asset_ids: vec![AssetId::Near],
            r#for: Some(AccountOrDexId::Dex(DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            })),
        },
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "new".to_string(),
            args: Base64VecU8(vec![]),
            attached_assets: HashMap::new(),
        },
        Operation::TransferAsset {
            to: AccountOrDexId::Dex(DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            }),
            asset_id: AssetId::Near,
            amount: TokenAmount::new(transfer_amount.as_yoctonear()),
        },
        Operation::SwapSimple {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Same).unwrap()),
            asset_in: AssetId::Near,
            asset_out: AssetId::Near,
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                swap_amount.as_yoctonear(),
            ))),
            constraint: None,
            quote_improvement_fee: None,
        },
        Operation::Withdraw {
            asset_id: AssetId::Near,
            amount: WithdrawAmount::Exact(TokenAmount::new(withdraw_amount.as_yoctonear())),
            to: None,
            rescue_address: None,
        },
    ];

    let result = user1
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": operations,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit
                .saturating_sub(transfer_amount)
                .saturating_sub(withdraw_amount)
                .as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(DexId {
            deployer: user1.id().clone(),
            id: dex_id_string,
        }),
        AssetId::Near,
        Some(U128(transfer_amount.as_yoctonear())),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(
            initial_near_deposit
                .saturating_sub(withdraw_amount)
                .as_yoctonear(),
        )),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_execute_operations_failure_reverts() {
    let deposit_amount = NearToken::from_near(1);

    let TestContext {
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;

    let operations = vec![Operation::Withdraw {
        asset_id: AssetId::Near,
        amount: WithdrawAmount::Full { at_least: None },
        to: None,
        rescue_address: None,
    }];

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(deposit_amount)
        .args_json(json!({
            "operations": operations,
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        None,
    )
    .await
    .unwrap();
    assert_total_in_custody(&dex_engine_contract, AssetId::Near, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn test_ft_transfer_call_failure_reverts() {
    let ft_total_supply = NearToken::from_near(10);
    let storage_deposit_amount = NearToken::from_near(1);
    let ft_transfer_amount = 1_000_000u128;
    let ft_withdraw_attempt = 1_000_000_000_000u128;

    let TestContext {
        dex_engine_contract,
        ft1,
        user1,
        deployer,
        ..
    } = setup_test_environment().await;

    ft_storage_deposit(&ft1, &user1).await;

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;

    let operations = vec![Operation::Withdraw {
        asset_id: AssetId::Nep141(ft1.id().clone()),
        amount: WithdrawAmount::Exact(TokenAmount::new(ft_withdraw_attempt)),
        to: None,
        rescue_address: None,
    }];

    let initial_ft_balance = ft1
        .view("ft_balance_of")
        .args_json(json!({
            "account_id": user1.id(),
        }))
        .await
        .unwrap()
        .json::<U128>()
        .unwrap();

    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_transfer_amount),
            "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(result.json::<U128>().unwrap() == U128(0));

    assert_ft_balance(&user1, ft1.clone(), initial_ft_balance)
        .await
        .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(0)),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(0)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_execute_operations_liquidity_and_swaps() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(5);
    let ft_deposit_amount = 1_000_000u128;
    let pool_creation_fee = NearToken::from_millinear(10);
    let swap_amount_in = NearToken::from_millinear(1);
    let lp1_near_amount = NearToken::from_near(1);
    let lp1_ft1_amount = 500_000u128;
    let lp2_ft1_amount = 200_000u128;
    let lp2_ft2_amount = 600_000u128;

    let TestContext {
        dex_engine_contract,
        ft1,
        ft2,
        user1,
        deployer,
        ..
    } = setup_test_environment().await;
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: user1.id().clone(),
        id: dex_id_string.clone(),
    };

    ft_storage_deposit(&ft1, &user1).await;
    ft_storage_deposit(&ft2, &user1).await;

    for ft in [&ft1, &ft2] {
        let result = deployer
            .call(ft.id(), "ft_transfer")
            .args_json(json!({
                "receiver_id": user1.id(),
                "amount": U128(ft_total_supply.as_yoctonear()),
            }))
            .deposit(NearToken::from_yoctonear(1))
            .max_gas()
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [
                AssetId::Near,
                AssetId::Nep141(ft1.id().clone()),
                AssetId::Nep141(ft2.id().clone())
            ],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [
                AssetId::Near,
                AssetId::Nep141(ft1.id().clone()),
                AssetId::Nep141(ft2.id().clone())
            ],
            "for": AccountOrDexId::Dex(DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            }),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;
    ft_storage_deposit_for(&ft2, &user1, dex_engine_contract.id()).await;

    let result = user1
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    for ft in [&ft1, &ft2] {
        let result = user1
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(ft_deposit_amount),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }

    let operations = vec![
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "new".to_string(),
            args: Base64VecU8(vec![]),
            attached_assets: HashMap::new(),
        },
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "create_pool".to_string(),
            args: Base64VecU8(
                near_sdk::borsh::to_vec(&CreatePoolArgs {
                    assets: (AssetId::Near, AssetId::Nep141(ft1.id().clone())),
                })
                .unwrap(),
            ),
            attached_assets: HashMap::from_iter([(
                AssetId::Near,
                TokenAmount::new(pool_creation_fee.as_yoctonear()),
            )]),
        },
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "create_pool".to_string(),
            args: Base64VecU8(
                near_sdk::borsh::to_vec(&CreatePoolArgs {
                    assets: (
                        AssetId::Nep141(ft1.id().clone()),
                        AssetId::Nep141(ft2.id().clone()),
                    ),
                })
                .unwrap(),
            ),
            attached_assets: HashMap::from_iter([(
                AssetId::Near,
                TokenAmount::new(pool_creation_fee.as_yoctonear()),
            )]),
        },
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "add_liquidity".to_string(),
            args: Base64VecU8(near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap()),
            attached_assets: HashMap::from_iter([
                (
                    AssetId::Near,
                    TokenAmount::new(lp1_near_amount.as_yoctonear()),
                ),
                (
                    AssetId::Nep141(ft1.id().clone()),
                    TokenAmount::new(lp1_ft1_amount),
                ),
            ]),
        },
        Operation::DexCall {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            method: "add_liquidity".to_string(),
            args: Base64VecU8(near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 1 }).unwrap()),
            attached_assets: HashMap::from_iter([
                (
                    AssetId::Nep141(ft1.id().clone()),
                    TokenAmount::new(lp2_ft1_amount),
                ),
                (
                    AssetId::Nep141(ft2.id().clone()),
                    TokenAmount::new(lp2_ft2_amount),
                ),
            ]),
        },
        Operation::SwapSimple {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            message: Base64VecU8(
                near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap(),
            ),
            asset_in: AssetId::Near,
            asset_out: AssetId::Nep141(ft1.id().clone()),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                swap_amount_in.as_yoctonear(),
            ))),
            constraint: None,
            quote_improvement_fee: None,
        },
        Operation::SwapSimple {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            message: Base64VecU8(
                near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 1 }).unwrap(),
            ),
            asset_in: AssetId::Nep141(ft1.id().clone()),
            asset_out: AssetId::Nep141(ft2.id().clone()),
            amount: SwapOperationAmount::OutputOfLastIn,
            constraint: None,
            quote_improvement_fee: None,
        },
    ];

    let ft2_balance_before = user1
        .view(dex_engine_contract.id(), "asset_balance_of")
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft2.id().clone()),
            "of": AccountOrDexId::Account(user1.id().clone()),
        }))
        .await
        .unwrap()
        .json::<U128>()
        .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": operations,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let ft2_balance_after = user1
        .view(dex_engine_contract.id(), "asset_balance_of")
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft2.id().clone()),
            "of": AccountOrDexId::Account(user1.id().clone()),
        }))
        .await
        .unwrap()
        .json::<U128>()
        .unwrap();
    let ft2_balance_after_lp_add = ft2_balance_before.0.checked_sub(lp2_ft2_amount).unwrap();
    let amount_out = ft2_balance_after
        .0
        .checked_sub(ft2_balance_after_lp_add)
        .unwrap();
    assert_eq!(amount_out, 1493);

    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear() - 3250000000000000000000,
        )), // converted to storage deposit
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft2.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(
            lp1_near_amount.as_yoctonear() + swap_amount_in.as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    // same as it was, since it was an intermediate asset
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(lp1_ft1_amount + lp2_ft1_amount)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id),
        AssetId::Nep141(ft2.id().clone()),
        Some(U128(lp2_ft2_amount - amount_out)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft2.id().clone()),
        Some(U128(ft_deposit_amount - lp2_ft2_amount + amount_out)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_operations_with_ft_deposit() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(5);
    let ft_deposit_amount = 1_000_000u128;
    let ft_transfer_to_dex = 200_000u128;
    let ft_swap_amount = 100_000u128;

    let TestContext {
        dex_engine_contract,
        ft1,
        user1,
        user2,
        deployer,
        ..
    } = setup_test_environment().await;
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: user1.id().clone(),
        id: dex_id_string.clone(),
    };

    ft_storage_deposit(&ft1, &user1).await;

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Dex(DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            }),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user2.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            "method": "new",
            "args": BASE64_STANDARD.encode([]),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;

    let operations = vec![
        Operation::TransferAsset {
            to: AccountOrDexId::Dex(DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            }),
            asset_id: AssetId::Nep141(ft1.id().clone()),
            amount: TokenAmount::new(ft_transfer_to_dex),
        },
        Operation::SwapSimple {
            dex_id: DexId {
                deployer: user1.id().clone(),
                id: dex_id_string.clone(),
            },
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Same).unwrap()),
            asset_in: AssetId::Nep141(ft1.id().clone()),
            asset_out: AssetId::Nep141(ft1.id().clone()),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                ft_swap_amount,
            ))),
            constraint: None,
            quote_improvement_fee: None,
        },
        Operation::Withdraw {
            asset_id: AssetId::Nep141(ft1.id().clone()),
            amount: WithdrawAmount::Full { at_least: None },
            to: Some(user1.id().clone()),
            rescue_address: Some(user2.id().clone()),
        },
    ];

    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        None,
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(DexId {
            deployer: user1.id().clone(),
            id: dex_id_string,
        }),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_transfer_to_dex)),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_transfer_to_dex)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_regular_flow() {
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(20);
    let ft_deposit_amount = 1_000_000_000u128;
    let pool_creation_fee = NearToken::from_millinear(10);
    let add_liquidity_near = NearToken::from_near(1);
    let add_liquidity_ft = 1_000_000u128;
    let swap_amount_in = NearToken::from_millinear(100);
    let remove_liquidity_near = NearToken::from_millinear(500);
    let remove_liquidity_ft = 500_000u128;
    let withdraw_near_amount = NearToken::from_near(1);
    let withdraw_ft_amount = 100_000_000u128;

    let TestContext {
        sandbox,
        dex_engine_contract,
        ft1,
        deployer,
        ..
    } = setup_test_environment().await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: dex_id_string.clone(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let initial_near_balance = near_balance_after_refunds(&sandbox, &deployer).await;
    let mut total_near_burnt = NearToken::from_yoctonear(0);
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        None,
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Dex(dex_id.clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        None,
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        None,
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(deployer.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);

    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(initial_near_deposit)
            .saturating_sub(total_near_burnt)
            .saturating_sub(NearToken::from_yoctonear(2)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();

    ft_storage_deposit_for(&ft1, ft1.as_account(), dex_engine_contract.id()).await;

    let initial_ft_balance = ft1
        .view("ft_balance_of")
        .args_json(json!({
            "account_id": deployer.id(),
        }))
        .await
        .unwrap()
        .json::<U128>()
        .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(0)),
    )
    .await
    .unwrap();
    let result = deployer
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert_ft_balance(
        &deployer,
        ft1.clone(),
        U128(initial_ft_balance.0 - ft_deposit_amount),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "new",
            "args": BASE64_STANDARD.encode([]),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert!(result.json::<Base64VecU8>().unwrap().0.is_empty());

    let storage_usage_by_dex_before_pool_creation = dex_engine_contract
        .view("dex_storage_balance_of")
        .args_json(json!({
            "dex_id": dex_id.clone(),
        }))
        .await
        .unwrap()
        .json::<StorageBalance>()
        .unwrap();
    assert_eq!(
        storage_usage_by_dex_before_pool_creation.total,
        NearToken::from_yoctonear(20000000000000000000000000),
    );
    let storage_usage_by_engine_before_pool_creation = dex_engine_contract
        .view_account()
        .await
        .unwrap()
        .storage_usage;

    let near_for_create_pool = pool_creation_fee;
    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "create_pool",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&CreatePoolArgs {
                assets: (AssetId::Near, AssetId::Nep141(ft1.id().clone())),
            }).unwrap()),
            "attached_assets": {
                "near": near_for_create_pool,
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    let result = result.json::<Base64VecU8>().unwrap();
    let pool_id = near_sdk::borsh::from_slice::<CreatePoolResponse>(&result.0)
        .unwrap()
        .pool_id;

    let storage_usage_by_dex_after_pool_creation = dex_engine_contract
        .view("dex_storage_balance_of")
        .args_json(json!({
            "dex_id": dex_id.clone(),
        }))
        .await
        .unwrap()
        .json::<StorageBalance>()
        .unwrap();
    let storage_usage_by_engine_after_pool_creation = dex_engine_contract
        .view_account()
        .await
        .unwrap()
        .storage_usage;
    assert_eq!(
        storage_usage_by_dex_after_pool_creation.total,
        NearToken::from_yoctonear(20002100000000000000000000),
    );

    let pool_storage_cost = storage_usage_by_dex_after_pool_creation
        .total
        .checked_sub(storage_usage_by_dex_before_pool_creation.total)
        .unwrap();
    assert_eq!(
        storage_usage_by_dex_before_pool_creation.available,
        storage_usage_by_dex_after_pool_creation.available,
    );
    assert_eq!(
        near_sdk::env::storage_byte_cost()
            .checked_mul(
                storage_usage_by_engine_after_pool_creation
                    .checked_sub(storage_usage_by_engine_before_pool_creation)
                    .unwrap() as u128,
            )
            .unwrap(),
        pool_storage_cost,
    );

    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(total_near_burnt)
            .saturating_sub(initial_near_deposit)
            .saturating_sub(NearToken::from_yoctonear(5)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear() - pool_storage_cost.as_yoctonear(),
        )),
    )
    .await
    .unwrap();

    #[near(serializers=[borsh])]
    struct AddLiquidityResponse;
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount)),
    )
    .await
    .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "add_liquidity",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&AddLiquidityArgs {
                pool_id,
            }).unwrap()),
            "attached_assets": {
                "near": U128(add_liquidity_near.as_yoctonear()),
                format!("nep141:{}", ft1.id()): U128(add_liquidity_ft),
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    let response = result.json::<Base64VecU8>().unwrap();
    let _ = near_sdk::borsh::from_slice::<AddLiquidityResponse>(&response.0).unwrap();
    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(total_near_burnt)
            .saturating_sub(initial_near_deposit)
            .saturating_sub(NearToken::from_yoctonear(6)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear()
                - pool_storage_cost.as_yoctonear()
                - add_liquidity_near.as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount - add_liquidity_ft)),
    )
    .await
    .unwrap();

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount - add_liquidity_ft)),
    )
    .await
    .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool {
                pool_id,
            }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount_in.as_yoctonear())),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    let result: (U128, U128) = result.json().unwrap();
    assert_eq!(result, (U128(100000000000000000000000), U128(90909)));
    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(total_near_burnt)
            .saturating_sub(initial_near_deposit)
            .saturating_sub(NearToken::from_yoctonear(7)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear()
                - pool_storage_cost.as_yoctonear()
                - add_liquidity_near.as_yoctonear()
                - swap_amount_in.as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(ft_deposit_amount - add_liquidity_ft + 90909)),
    )
    .await
    .unwrap();

    #[near(serializers=[borsh])]
    struct RemoveLiquidityResponse;
    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "remove_liquidity",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&RemoveLiquidityArgs {
                pool_id,
                assets_to_remove: (TokenAmount::new(remove_liquidity_near.as_yoctonear()), TokenAmount::new(remove_liquidity_ft)),
            }).unwrap()),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    let response = result.json::<Base64VecU8>().unwrap();
    let _ = near_sdk::borsh::from_slice::<RemoveLiquidityResponse>(&response.0).unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear()
                - pool_storage_cost.as_yoctonear()
                - add_liquidity_near.as_yoctonear()
                - swap_amount_in.as_yoctonear()
                + remove_liquidity_near.as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(
            ft_deposit_amount - add_liquidity_ft + 90909 + remove_liquidity_ft,
        )),
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": WithdrawAmount::Exact(TokenAmount::new(withdraw_near_amount.as_yoctonear())),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert!(result.json::<bool>().unwrap());
    wait_for_blocks(&sandbox, 1).await;
    assert_near_balance(
        &deployer,
        initial_near_balance
            .saturating_sub(total_near_burnt)
            .saturating_sub(initial_near_deposit)
            .saturating_sub(NearToken::from_yoctonear(9))
            .saturating_add(withdraw_near_amount),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Near,
        Some(U128(
            initial_near_deposit.as_yoctonear()
                - pool_storage_cost.as_yoctonear()
                - add_liquidity_near.as_yoctonear()
                - swap_amount_in.as_yoctonear()
                + remove_liquidity_near.as_yoctonear()
                - withdraw_near_amount.as_yoctonear(),
        )),
    )
    .await
    .unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft1.id().clone()),
            "amount": WithdrawAmount::Exact(TokenAmount::new(withdraw_ft_amount)),
            "withdraw_to": null,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    track_tokens_burnt(&result, &mut total_near_burnt);
    assert!(result.json::<bool>().unwrap());
    assert_ft_balance(
        &deployer,
        ft1.clone(),
        U128(initial_ft_balance.0 - ft_deposit_amount + withdraw_ft_amount),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft1.id().clone()),
        Some(U128(
            ft_deposit_amount - add_liquidity_ft + 90909 + remove_liquidity_ft - withdraw_ft_amount,
        )),
    )
    .await
    .unwrap();

    #[near(serializers=[borsh])]
    struct GetPoolArgs {
        pool_id: PoolId,
    }
    let result = dex_engine_contract
        .view("dex_view")
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "get_pool",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&GetPoolArgs {
                pool_id,
            }).unwrap()),
        }))
        .await
        .unwrap();
    let pool_view_result = result.json::<Base64VecU8>().unwrap();
    let pool: Option<SimplePool> = near_sdk::borsh::from_slice(&pool_view_result.0).unwrap();
    assert_eq!(
        pool,
        Some(SimplePool {
            assets: (
                AssetWithBalance {
                    asset_id: AssetId::Near,
                    balance: TokenAmount::new(
                        add_liquidity_near.as_yoctonear() + swap_amount_in.as_yoctonear()
                            - remove_liquidity_near.as_yoctonear()
                    ),
                },
                AssetWithBalance {
                    asset_id: AssetId::Nep141(ft1.id().clone()),
                    balance: TokenAmount::new(add_liquidity_ft - 90909 - remove_liquidity_ft),
                },
            ),
            owner_id: deployer.id().clone(),
        })
    );
}

#[tokio::test]
async fn test_swap_constraints() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(5);
    let ft_deposit_amount = 1_000_000u128;
    let pool_creation_fee = NearToken::from_millinear(10);
    let lp_near_amount = NearToken::from_near(1);
    let lp_ft_amount = 500_000u128;
    let swap_amount_in = NearToken::from_millinear(1);

    let TestContext {
        dex_engine_contract,
        ft1,
        user1,
        deployer,
        ..
    } = setup_test_environment().await;
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: user1.id().clone(),
        id: dex_id_string.clone(),
    };

    ft_storage_deposit(&ft1, &user1).await;

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Dex(dex_id.clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;

    let result = user1
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "new",
            "args": BASE64_STANDARD.encode([]),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "create_pool",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&CreatePoolArgs {
                assets: (AssetId::Near, AssetId::Nep141(ft1.id().clone())),
            }).unwrap()),
            "attached_assets": {
                "near": pool_creation_fee,
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "add_liquidity",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap()),
            "attached_assets": {
                "near": U128(lp_near_amount.as_yoctonear()),
                format!("nep141:{}", ft1.id()): U128(lp_ft_amount),
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    // (1_000_000_000_000_000_000_000 * 500_000) / (1_000_000_000_000_000_000_000_000 + 1_000_000_000_000_000_000_000) = 499
    let expected_output = 499u128;
    let result = user1
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount_in.as_yoctonear())),
            "constraint": U128(expected_output),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result: (U128, U128) = result.json().unwrap();
    assert_eq!(result.1.0, expected_output);

    // Should fail (min output too high)
    let result = user1
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount_in.as_yoctonear())),
            "constraint": U128(1_000_000),
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());

    let exact_output = 100u128;

    let result = user1
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactOut(TokenAmount::new(exact_output)),
            // 1 near should be more than enough
            "constraint": U128(NearToken::from_near(1).as_yoctonear()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result: (U128, U128) = result.json().unwrap();
    assert_eq!(result.1.0, exact_output);
    assert!(result.0.0 < NearToken::from_near(1).as_yoctonear());

    // Should fail (max input too low)
    let result = user1
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactOut(TokenAmount::new(exact_output)),
            "constraint": U128(1),
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());
}

#[tokio::test]
async fn test_simulate_swap_simple() {
    let ft_total_supply = NearToken::from_near(1_000_000_000);
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(5);
    let ft_deposit_amount = 1_000_000u128;
    let pool_creation_fee = NearToken::from_millinear(10);
    let lp_near_amount = NearToken::from_near(1);
    let lp_ft_amount = 500_000u128;
    let swap_amount_in = NearToken::from_millinear(1);

    let TestContext {
        dex_engine_contract,
        ft1,
        user1,
        deployer,
        ..
    } = setup_test_environment().await;
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id_string = "dex".to_string();
    let dex_id = DexId {
        deployer: user1.id().clone(),
        id: dex_id_string.clone(),
    };

    ft_storage_deposit(&ft1, &user1).await;

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(ft_total_supply.as_yoctonear()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Dex(dex_id.clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    ft_storage_deposit_for(&ft1, &user1, dex_engine_contract.id()).await;

    let result = user1
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id_string,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft_deposit_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "new",
            "args": BASE64_STANDARD.encode([]),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "create_pool",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&CreatePoolArgs {
                assets: (AssetId::Near, AssetId::Nep141(ft1.id().clone())),
            }).unwrap()),
            "attached_assets": {
                "near": pool_creation_fee,
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "method": "add_liquidity",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap()),
            "attached_assets": {
                "near": U128(lp_near_amount.as_yoctonear()),
                format!("nep141:{}", ft1.id()): U128(lp_ft_amount),
            },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let simulated_result = dex_engine_contract
        .view("simulate_swap_simple")
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "trader": user1.id().clone(),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount_in.as_yoctonear())),
        }))
        .await
        .unwrap()
        .json::<(U128, U128)>()
        .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "swap_simple")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id.clone(),
            "message": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap()),
            "asset_in": AssetId::Near,
            "asset_out": AssetId::Nep141(ft1.id().clone()),
            "amount": SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount_in.as_yoctonear())),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let actual_result: (U128, U128) = result.json().unwrap();

    assert_eq!(
        simulated_result, actual_result,
        "Simulated swap result should match actual swap result"
    );
}

#[tokio::test]
async fn test_withdraw_at_least() {
    let storage_deposit_amount = NearToken::from_near(5);
    let initial_near_deposit = NearToken::from_near(3);

    let TestContext {
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Near],
            "for": AccountOrDexId::Account(user1.id().clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": WithdrawAmount::Full { at_least: Some(TokenAmount::new(initial_near_deposit.as_yoctonear())) },
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(result.json::<bool>().unwrap());

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(0)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    // Should fail (4 NEAR requested > 3 NEAR initial deposit)
    let result = user1
        .call(dex_engine_contract.id(), "withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": WithdrawAmount::Full { at_least: Some(TokenAmount::new(NearToken::from_near(4).as_yoctonear())) },
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());

    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        AssetId::Near,
        Some(U128(initial_near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_dex_code_deployment_permissions() {
    let TestContext {
        dex_engine_contract,
        user1,
        user2,
        deployer,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;
    let dex_wasm = &get_compiled_wasms().await.test_dex_wasm;

    let deploy = |account: &near_workspaces::Account| {
        account
            .call(dex_engine_contract.id(), "deploy_dex_code")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "last_part_of_id": "dex",
                "code_base64": BASE64_STANDARD.encode(dex_wasm),
            }))
            .transact()
    };
    for account in [&deployer, &user1] {
        let result = account
            .call(dex_engine_contract.id(), "dex_storage_deposit")
            .max_gas()
            .deposit(engine_dex_storage_deposit())
            .args_json(json!({
                "dex_id": DexId {
                    deployer: account.id().clone(),
                    id: "dex".to_string(),
                },
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }

    let trusted_code_deployer: AccountId = dex_engine_contract
        .view("get_trusted_code_deployer")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(&trusted_code_deployer, deployer.id());

    // Untrusted accounts can't deploy code or take the permission
    let result = deploy(&user1).await.unwrap();
    assert!(format!("{result:?}").contains("Only the trusted code deployer can deploy dex code"));
    let result = user1
        .call(dex_engine_contract.id(), "set_trusted_code_deployer")
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "account_id": user1.id() }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());

    let result = deploy(&deployer).await.unwrap();
    assert_success(&result).unwrap();

    // The permission can be transferred
    set_trusted_code_deployer(&dex_engine_contract, &deployer, &user1).await;
    let result = deploy(&user1).await.unwrap();
    assert_success(&result).unwrap();
    let result = deploy(&deployer).await.unwrap();
    assert!(format!("{result:?}").contains("Only the trusted code deployer can deploy dex code"));
    let result = deploy(&user2).await.unwrap();
    assert!(!result.is_success());
}

#[tokio::test]
async fn test_deploy_invalid_dex_code() {
    let TestContext {
        dex_engine_contract,
        deployer,
        ..
    } = setup_test_environment().await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    // Parses, but its only function returns an i64 where its type says i32
    let invalid_code = [
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic and version
        0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, // type: () -> i32
        0x03, 0x02, 0x01, 0x00, // function of the type
        0x0a, 0x06, 0x01, 0x04, 0x00, 0x42, 0x00, 0x0b, // body: i64.const 0
    ];

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": "dex",
            "code_base64": BASE64_STANDARD.encode(invalid_code),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Invalid dex code"));

    let result = dex_engine_contract
        .view("dex_code")
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_total_storage_balances() {
    let storage_deposit_amount = NearToken::from_millinear(500);
    let registration_deposit_amount = NearToken::from_millinear(10);
    let storage_withdraw_amount = NearToken::from_millinear(100);
    let initial_near_deposit = NearToken::from_near(1);
    let dex_storage_deposit_amount = NearToken::from_millinear(300);
    let user_storage_deposit_amount = NearToken::from_millinear(200);
    let dex_storage_withdraw_amount = NearToken::from_near(1);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user2,
        user3,
        user4,
        user5,
        deployer,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;
    let wasms = get_compiled_wasms().await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let new_account_id: AccountId = "new-account.test.near".parse().unwrap();
    let accounts = [
        user1.id(),
        user2.id(),
        user3.id(),
        user4.id(),
        user5.id(),
        deployer.id(),
        &new_account_id,
    ];
    let dexes = [&dex_id];

    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();
    assert_untracked_near(&dex_engine_contract).await.unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(storage_deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.users.total,
        total_storage_balances_before
            .users
            .total
            .saturating_add(storage_deposit_amount),
    );
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(registration_deposit_amount)
        .args_json(json!({
            "account_id": new_account_id,
            "registration_only": true,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = user2
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(registration_deposit_amount)
        .args_json(json!({
            "registration_only": true,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.users.total,
        total_storage_balances_before.users.total,
    );
    assert_eq!(
        total_storage_balances_after.users.available,
        total_storage_balances_before.users.available,
    );

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = user2
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141("some-token.test.near".parse().unwrap())],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.users.total,
        total_storage_balances_before.users.total,
    );
    assert!(
        total_storage_balances_after.users.available
            < total_storage_balances_before.users.available
    );
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = user2
        .call(dex_engine_contract.id(), "storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "amount": storage_withdraw_amount,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.users.total,
        total_storage_balances_before
            .users
            .total
            .saturating_sub(storage_withdraw_amount),
    );
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = user3
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(initial_near_deposit)
        .args_json(json!({
            "operations": [
                Operation::StorageDeposit {
                    amount: TokenAmount::new(dex_storage_deposit_amount.as_yoctonear()),
                    r#for: Some(AccountOrDexId::Dex(dex_id.clone())),
                },
                Operation::StorageDeposit {
                    amount: TokenAmount::new(user_storage_deposit_amount.as_yoctonear()),
                    r#for: Some(AccountOrDexId::Account(user4.id().clone())),
                },
            ],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.dexes.total,
        total_storage_balances_before
            .dexes
            .total
            .saturating_add(dex_storage_deposit_amount),
    );
    assert_eq!(
        total_storage_balances_after.users.total,
        total_storage_balances_before
            .users
            .total
            .saturating_add(user_storage_deposit_amount),
    );
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(
            initial_near_deposit
                .saturating_sub(dex_storage_deposit_amount)
                .saturating_sub(user_storage_deposit_amount)
                .as_yoctonear(),
        )),
    )
    .await
    .unwrap();
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();
    assert_untracked_near(&dex_engine_contract).await.unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": "dex",
            "code_base64": BASE64_STANDARD.encode(with_padding_section(&wasms.test_dex_wasm, 1000)),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.dexes.total,
        total_storage_balances_before.dexes.total,
    );
    assert_ne!(
        total_storage_balances_after.dexes.available,
        total_storage_balances_before.dexes.available,
    );
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    let total_storage_balances_before = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id,
            "amount": dex_storage_withdraw_amount,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let total_storage_balances_after = get_total_storage_balances(&dex_engine_contract)
        .await
        .unwrap();
    assert_eq!(
        total_storage_balances_after.dexes.total,
        total_storage_balances_before
            .dexes
            .total
            .saturating_sub(dex_storage_withdraw_amount),
    );
    assert_total_storage_balances(&dex_engine_contract, &accounts, &dexes)
        .await
        .unwrap();

    wait_for_blocks(&sandbox, 3).await;
    assert_untracked_near(&dex_engine_contract).await.unwrap();
}

#[tokio::test]
async fn test_untracked_near() {
    let transfer_amount = NearToken::from_near(3);
    let deposit_amount = NearToken::from_near(2);
    let max_gas_reward = NearToken::from_millinear(10);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;

    wait_for_blocks(&sandbox, 3).await;
    let untracked_near_initial = assert_untracked_near(&dex_engine_contract).await.unwrap();

    let result = user1
        .transfer_near(dex_engine_contract.id(), transfer_amount)
        .await
        .unwrap();
    assert!(result.is_success());
    let untracked_near_after_transfer = assert_untracked_near(&dex_engine_contract).await.unwrap();
    assert_eq!(
        untracked_near_after_transfer,
        untracked_near_initial.saturating_add(transfer_amount),
    );

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(deposit_amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    wait_for_blocks(&sandbox, 3).await;
    let untracked_near_after_deposit = assert_untracked_near(&dex_engine_contract).await.unwrap();
    assert!(untracked_near_after_deposit >= untracked_near_after_transfer);
    assert!(
        untracked_near_after_deposit < untracked_near_after_transfer.saturating_add(max_gas_reward)
    );
}

#[tokio::test]
async fn test_rescue() {
    let untracked_ft_amount = 1000u128;
    let tracked_ft_amount = 500u128;
    let partial_rescue_amount = 400u128;
    let near_transfer_amount = NearToken::from_near(2);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user2,
        user3,
        deployer,
        ft1: ft,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
        ..Default::default()
    })
    .await;
    let pauser = create_pauser(&sandbox).await;
    let dex_engine_account = dex_engine_contract.as_account();

    let result = deployer
        .call(ft.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(untracked_ft_amount),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(ft.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(tracked_ft_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(tracked_ft_amount)),
    )
    .await
    .unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "to": user1.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Method rescue is private"));

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Contract must be paused to rescue assets"));

    set_paused(&dex_engine_contract, &pauser, true).await;

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "amount": U128(untracked_ft_amount + 1),
            "to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains(&format!("only {untracked_ft_amount} is untracked")));
    assert_ft_balance(&user2, ft.clone(), U128(0))
        .await
        .unwrap();

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "amount": U128(partial_rescue_amount),
            "to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_ft_balance(&user2, ft.clone(), U128(partial_rescue_amount))
        .await
        .unwrap();

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_ft_balance(&user2, ft.clone(), U128(untracked_ft_amount))
        .await
        .unwrap();
    assert_ft_balance(dex_engine_account, ft.clone(), U128(tracked_ft_amount))
        .await
        .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Nep141(ft.id().clone()),
        Some(U128(tracked_ft_amount)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        AssetId::Nep141(ft.id().clone()),
        Some(U128(tracked_ft_amount)),
    )
    .await
    .unwrap();

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Nep141(ft.id().clone()),
            "to": user2.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Nothing to rescue"));

    let result = user1
        .transfer_near(dex_engine_contract.id(), near_transfer_amount)
        .await
        .unwrap();
    assert!(result.is_success());
    wait_for_blocks(&sandbox, 3).await;
    let untracked_near = assert_untracked_near(&dex_engine_contract).await.unwrap();
    assert!(untracked_near >= near_transfer_amount);

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": U128(untracked_near.as_yoctonear() + 1),
            "to": user3.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Can't rescue"));

    let user3_balance_before = user3.view_account().await.unwrap().balance;
    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Near,
            "amount": U128(near_transfer_amount.as_yoctonear()),
            "to": user3.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_near_balance(
        &user3,
        user3_balance_before.saturating_add(near_transfer_amount),
    )
    .await
    .unwrap();
    wait_for_blocks(&sandbox, 3).await;
    assert_untracked_near(&dex_engine_contract).await.unwrap();

    set_paused(&dex_engine_contract, &pauser, false).await;

    let result = dex_engine_account
        .call(dex_engine_contract.id(), "rescue")
        .max_gas()
        .args_json(json!({
            "asset_id": AssetId::Near,
            "to": user3.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Contract must be paused to rescue assets"));
}

#[tokio::test]
async fn test_registered_assets_index() {
    let near_deposit = NearToken::from_near(1);

    let TestContext {
        dex_engine_contract,
        user1,
        user2,
        ft1,
        ft2,
        ft3,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;
    let new_account_id: AccountId = "new-account.test.near".parse().unwrap();
    let dex_id: DexId = format!("{}/unlisted", user2.id()).parse().unwrap();

    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(near_deposit)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let user1_registered_assets = vec![
        (AssetId::Near, U128(near_deposit.as_yoctonear())),
        (AssetId::Nep141(ft1.id().clone()), U128(0)),
        (AssetId::Nep141(ft2.id().clone()), U128(0)),
        (AssetId::Nep141(ft3.id().clone()), U128(0)),
    ];
    let user1_of = AccountOrDexId::Account(user1.id().clone());
    assert_eq!(
        get_registered_assets(&dex_engine_contract, &user1_of, 0, 10)
            .await
            .unwrap(),
        user1_registered_assets,
    );
    assert_eq!(
        get_registered_assets(&dex_engine_contract, &user1_of, 1, 2)
            .await
            .unwrap(),
        user1_registered_assets[1..3],
    );
    assert!(
        get_registered_assets(&dex_engine_contract, &user1_of, 4, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        get_registered_assets(
            &dex_engine_contract,
            &AccountOrDexId::Account(new_account_id.clone()),
            0,
            10
        )
        .await
        .unwrap()
        .is_empty()
    );

    // Registering what's registered changes nothing
    let result = user1
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft2.id().clone()), AssetId::Near],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        get_registered_assets(&dex_engine_contract, &user1_of, 0, 10)
            .await
            .unwrap(),
        user1_registered_assets,
    );

    let result = user2
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": AccountOrDexId::Account(new_account_id.clone()),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        get_registered_assets(
            &dex_engine_contract,
            &AccountOrDexId::Account(new_account_id.clone()),
            0,
            10
        )
        .await
        .unwrap(),
        vec![(AssetId::Nep141(ft1.id().clone()), U128(0))],
    );

    // The assets of a dex can be listed too
    let dex_of = AccountOrDexId::Dex(dex_id.clone());
    assert!(
        get_registered_assets(&dex_engine_contract, &dex_of, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let result = user2
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft3.id().clone()), AssetId::Near],
            "for": dex_of.clone(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        get_registered_assets(&dex_engine_contract, &dex_of, 0, 10)
            .await
            .unwrap(),
        vec![
            (AssetId::Nep141(ft3.id().clone()), U128(0)),
            (AssetId::Near, U128(0)),
        ],
    );
    let are_registered: bool = dex_engine_contract
        .view("are_assets_registered")
        .args_json(json!({
            "asset_ids": [AssetId::Near, AssetId::Nep141(ft3.id().clone())],
            "for": dex_of.clone(),
        }))
        .await
        .unwrap()
        .json()
        .unwrap();
    assert!(are_registered);
    let are_registered: bool = dex_engine_contract
        .view("are_assets_registered")
        .args_json(json!({
            "asset_ids": [AssetId::Nep141(ft1.id().clone())],
            "for": dex_of,
        }))
        .await
        .unwrap()
        .json()
        .unwrap();
    assert!(!are_registered);
    assert_untracked_near(&dex_engine_contract).await.unwrap();
}

#[tokio::test]
async fn test_is_paused() {
    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment().await;
    let pauser = create_pauser(&sandbox).await;

    assert!(!is_paused(&dex_engine_contract).await.unwrap());

    let result = user1
        .call(dex_engine_contract.id(), "pause")
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    println!("{result:?}");
    assert!(format!("{result:?}").contains("Only authorized accounts can pause the contract"));
    assert!(!is_paused(&dex_engine_contract).await.unwrap());

    set_paused(&dex_engine_contract, &pauser, true).await;
    assert!(is_paused(&dex_engine_contract).await.unwrap());

    // Storage balances don't change while paused either
    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(engine_user_storage_deposit())
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Contract is paused"));
    let result = user1
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({ "dex_id": format!("{}/dex", user1.id()) }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Contract is paused"));

    set_paused(&dex_engine_contract, &pauser, false).await;
    assert!(!is_paused(&dex_engine_contract).await.unwrap());

    let result = user1
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(engine_user_storage_deposit())
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    set_paused(&dex_engine_contract, &pauser, true).await;
    let result = user1
        .call(dex_engine_contract.id(), "storage_withdraw")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Contract is paused"));
}
#[tokio::test]
async fn test_dex_code_view() {
    let TestContext {
        dex_engine_contract,
        deployer,
        ..
    } = setup_test_environment().await;
    let wasms = get_compiled_wasms().await;
    let dex_wasm = &wasms.test_dex_wasm;

    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": dex_id.id,
            "code_base64": BASE64_STANDARD.encode(dex_wasm),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let code: Base64VecU8 = dex_engine_contract
        .view("dex_code")
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(&code.0, dex_wasm);

    let missing_dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "missing".to_string(),
    };
    let error = dex_engine_contract
        .view("dex_code")
        .args_json(json!({
            "dex_id": missing_dex_id,
        }))
        .await
        .unwrap_err();
    assert!(
        format!("{error:?}").contains("Dex code not found"),
        "{error:?}"
    );
}

#[tokio::test]
async fn test_call_after_dex_code_deploy() {
    let TestContext {
        dex_engine_contract,
        deployer,
        ..
    } = setup_test_environment().await;
    let wasms = get_compiled_wasms().await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let deploy = |code: &[u8], method: &str| {
        deployer
            .call(dex_engine_contract.id(), "deploy_dex_code")
            .gas(Gas::from_tgas(1_000))
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "last_part_of_id": dex_id.id,
                "code_base64": BASE64_STANDARD.encode(code),
                "call_after_deploy": DexCallAfterDeploy {
                    method: method.to_string(),
                    args: Base64VecU8(Vec::new()),
                    attached_assets: HashMap::new(),
                },
            }))
            .transact()
    };
    let dex_code = || async {
        dex_engine_contract
            .view("dex_code")
            .args_json(json!({
                "dex_id": dex_id,
            }))
            .await
            .unwrap()
            .json::<Base64VecU8>()
            .unwrap()
            .0
    };

    // The call runs on the new code as a dex call of the deployer, such as the dex's initialization
    let result = deploy(&wasms.test_dex_wasm, "new").await.unwrap();
    assert_success(&result).unwrap();
    assert_eq!(dex_code().await, wasms.test_dex_wasm);
    let result = deployer
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": dex_id,
            "method": "new",
            "args": Base64VecU8(Vec::new()),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("The contract has already been initialized"),
        "{result:?}"
    );

    // The code isn't deployed if the call fails
    let result = deploy(&wasms.otc_dex_wasm, "create_pool").await.unwrap();
    assert!(
        format!("{result:?}").contains("Failed to get function 'create_pool'"),
        "{result:?}"
    );
    assert_eq!(dex_code().await, wasms.test_dex_wasm);
}

#[tokio::test]
async fn test_translation_of_replaced_dex_code() {
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ..
    } = setup_test_environment().await;
    let wasms = get_compiled_wasms().await;

    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "dex_storage_deposit")
        .max_gas()
        .deposit(engine_dex_storage_deposit())
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let deploy = |code: &[u8]| {
        Function::new("deploy_dex_code")
            .args_json(json!({
                "last_part_of_id": dex_id.id,
                "code_base64": BASE64_STANDARD.encode(code),
            }))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(450))
    };
    let translate = || {
        Function::new("translate_dex_codes")
            .args_json(json!({
                "dex_ids": [dex_id],
            }))
            .gas(Gas::from_tgas(450))
    };
    let otc_only_view = || async {
        dex_engine_contract
            .view("dex_view")
            .args_json(json!({
                "dex_id": dex_id,
                "method": "get_balance",
                "args": Base64VecU8(Vec::new()),
            }))
            .await
            .unwrap_err()
    };

    let result = deployer
        .batch(dex_engine_contract.id())
        .call(deploy(&wasms.otc_dex_wasm))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    // The translation reads the otc code before the deployment stores the test dex's code, and
    // returns after it, so it's of code that the dex doesn't have anymore
    let result = deployer
        .batch(dex_engine_contract.id())
        .call(deploy(&wasms.test_dex_wasm))
        .call(translate())
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(
        format!("{result:?}").contains(&format!(
            "The code of {dex_id} changed while it was translated"
        )),
        "{result:?}"
    );
    let code: Base64VecU8 = dex_engine_contract
        .view("dex_code")
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(&code.0, &wasms.test_dex_wasm);
    let error = otc_only_view().await;
    assert!(
        format!("{error:?}").contains("Failed to get function 'get_balance'"),
        "{error:?}"
    );

    // Anyone can translate the code that the dex has again
    let result = user1
        .batch(dex_engine_contract.id())
        .call(translate())
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert!(result.failures().is_empty(), "{result:?}");
    let error = otc_only_view().await;
    assert!(
        format!("{error:?}").contains("Failed to get function 'get_balance'"),
        "{error:?}"
    );
}

#[tokio::test]
async fn test_referral_fees() {
    let pool_creation_fee = NearToken::from_millinear(10);
    let add_liquidity_ft1 = 1_000_000_000u128;
    let add_liquidity_ft2 = 2_000_000_000u128;
    let trader_ft1_for_swaps = 500_000_000u128;
    let first_swap_amount = 100_000_000u128;
    let second_swap_amount = 200_000_000u128;
    let exact_out_amount = 10_000_000u128;
    let deposited_swap_amount = 50_000_000u128;
    let user2_fee_fraction = FeeFraction::new(20_000); // 2%
    let user3_fee_fraction = FeeFraction::new(10_000); // 1%

    let wasms = get_compiled_wasms().await;
    let TestContext {
        dex_engine_contract,
        ft1,
        ft2,
        deployer,
        user1,
        user2,
        user3,
        user4,
        user5,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: wasms.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(pool_creation_fee)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    for (ft, amount) in [(&ft1, add_liquidity_ft1), (&ft2, add_liquidity_ft2)] {
        let result = deployer
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(amount),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let result = deployer
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "create_pool".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&CreatePoolArgs {
                            assets: (
                                AssetId::Nep141(ft1.id().clone()),
                                AssetId::Nep141(ft2.id().clone()),
                            ),
                        })
                        .unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([(
                        AssetId::Near,
                        TokenAmount::new(pool_creation_fee.as_yoctonear()),
                    )]),
                },
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "add_liquidity".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([
                        (AssetId::Nep141(ft1.id().clone()), TokenAmount::new(add_liquidity_ft1)),
                        (AssetId::Nep141(ft2.id().clone()), TokenAmount::new(add_liquidity_ft2)),
                    ]),
                },
            ],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(trader_ft1_for_swaps),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(trader_ft1_for_swaps),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let unregistered_referrer: AccountId = "unregistered.test.near".parse().unwrap();
    let swap_message =
        Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap());
    let ft1_to_ft2 =
        |amount: SwapRequestAmount, constraint: Option<TokenAmount>| Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: swap_message.clone(),
            asset_in: ft1_asset_id.clone(),
            asset_out: ft2_asset_id.clone(),
            amount: SwapOperationAmount::Amount(amount),
            constraint,
            quote_improvement_fee: None,
        };
    let execute = |operations: Vec<Operation>, referral_fees: Vec<(AccountId, FeeFraction)>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
                "referrer": user2.id(),
                "referral_fees": referral_fees,
            }))
            .transact()
    };
    let simulate = |amount: SwapRequestAmount, referral_fees: Vec<(AccountId, FeeFraction)>| {
        let view = dex_engine_contract
            .view("simulate_swap_simple")
            .args_json(json!({
                "dex_id": dex_id,
                "message": swap_message,
                "trader": user1.id(),
                "asset_in": ft1_asset_id,
                "asset_out": ft2_asset_id,
                "amount": amount,
                "referral_fees": referral_fees,
            }));
        async move { view.await.unwrap().json::<(U128, U128)>().unwrap() }
    };
    let balance = |of: AccountOrDexId, asset_id: &AssetId| {
        let dex_engine_contract = dex_engine_contract.clone();
        let asset_id = asset_id.clone();
        async move {
            get_inner_asset_balance(&dex_engine_contract, of, asset_id)
                .await
                .unwrap()
                .unwrap()
                .0
        }
    };
    let user1_balance = AccountOrDexId::Account(user1.id().clone());
    let user2_balance = AccountOrDexId::Account(user2.id().clone());
    let user3_balance = AccountOrDexId::Account(user3.id().clone());
    let dex_balance = AccountOrDexId::Dex(dex_id.clone());
    let fee_of = |amount: u128, fee_fraction: FeeFraction| {
        amount
            .checked_mul(u128::from(fee_fraction.get()))
            .unwrap()
            .checked_div(1_000_000)
            .unwrap()
    };

    // The fee is taken out of an exact input before the dex gets it, and only paid to
    // referrers who registered the input asset, so the trader keeps the unregistered one's
    let referral_fees = vec![
        (user2.id().clone(), user2_fee_fraction),
        (unregistered_referrer.clone(), user3_fee_fraction),
    ];
    let user2_fee = fee_of(first_swap_amount, user2_fee_fraction);
    let (simulated_amount_in, simulated_amount_out) = simulate(
        SwapRequestAmount::ExactIn(TokenAmount::new(first_swap_amount)),
        referral_fees.clone(),
    )
    .await;
    assert_eq!(simulated_amount_in, U128(first_swap_amount));
    let (_, amount_out_without_fee) = simulate(
        SwapRequestAmount::ExactIn(TokenAmount::new(first_swap_amount - user2_fee)),
        vec![],
    )
    .await;
    assert_eq!(simulated_amount_out, amount_out_without_fee);
    let dex_ft1_before = balance(dex_balance.clone(), &ft1_asset_id).await;
    let result = execute(
        vec![ft1_to_ft2(
            SwapRequestAmount::ExactIn(TokenAmount::new(first_swap_amount)),
            None,
        )],
        referral_fees,
    )
    .await
    .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        balance(user2_balance.clone(), &ft1_asset_id).await,
        user2_fee
    );
    assert_eq!(
        balance(dex_balance.clone(), &ft1_asset_id).await,
        dex_ft1_before + first_swap_amount - user2_fee
    );
    let mut user1_ft1 = trader_ft1_for_swaps - first_swap_amount;
    assert_eq!(
        balance(user1_balance.clone(), &ft1_asset_id).await,
        user1_ft1
    );
    assert_eq!(
        balance(user1_balance.clone(), &ft2_asset_id).await,
        simulated_amount_out.0
    );

    // Only the first swap of the operations pays referral fees
    let result = execute(
        vec![
            ft1_to_ft2(
                SwapRequestAmount::ExactIn(TokenAmount::new(second_swap_amount)),
                None,
            ),
            Operation::SwapSimple {
                dex_id: dex_id.clone(),
                message: swap_message.clone(),
                asset_in: ft2_asset_id.clone(),
                asset_out: ft1_asset_id.clone(),
                amount: SwapOperationAmount::OutputOfLastIn,
                constraint: None,
                quote_improvement_fee: None,
            },
        ],
        vec![(user2.id().clone(), user2_fee_fraction)],
    )
    .await
    .unwrap();
    assert_success(&result).unwrap();
    let mut user2_ft1 = user2_fee + fee_of(second_swap_amount, user2_fee_fraction);
    assert_eq!(
        balance(user2_balance.clone(), &ft1_asset_id).await,
        user2_ft1
    );
    assert_eq!(balance(user2_balance.clone(), &ft2_asset_id).await, 0);
    user1_ft1 = balance(user1_balance.clone(), &ft1_asset_id).await;

    // For an exact output, the fee is added on top of what the dex takes, rounded up, so it's
    // the referrer's fraction of the total input, which the constraint limits
    let (dex_amount_in, _) = simulate(
        SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount)),
        vec![],
    )
    .await;
    let user3_fee = (dex_amount_in.0 * u128::from(user3_fee_fraction.get()))
        .div_ceil(1_000_000 - u128::from(user3_fee_fraction.get()));
    let total_amount_in = dex_amount_in.0 + user3_fee;
    let (simulated_amount_in, simulated_amount_out) = simulate(
        SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount)),
        vec![(user3.id().clone(), user3_fee_fraction)],
    )
    .await;
    assert_eq!(
        (simulated_amount_in, simulated_amount_out),
        (U128(total_amount_in), U128(exact_out_amount))
    );
    let result = execute(
        vec![ft1_to_ft2(
            SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount)),
            Some(TokenAmount::new(total_amount_in - 1)),
        )],
        vec![(user3.id().clone(), user3_fee_fraction)],
    )
    .await
    .unwrap();
    assert!(
        format!("{result:?}").contains("Input amount is greater than constraint"),
        "Expected the constraint to fail, got {result:#?}"
    );
    let result = execute(
        vec![ft1_to_ft2(
            SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount)),
            Some(TokenAmount::new(total_amount_in)),
        )],
        vec![(user3.id().clone(), user3_fee_fraction)],
    )
    .await
    .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        balance(user3_balance.clone(), &ft1_asset_id).await,
        user3_fee
    );
    user1_ft1 -= total_amount_in;
    assert_eq!(
        balance(user1_balance.clone(), &ft1_asset_id).await,
        user1_ft1
    );

    // Assets deposited with operations pay referral fees from the deposit
    let result = deployer
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(deposited_swap_amount),
            "msg": json!({
                "operations": [
                    ft1_to_ft2(SwapRequestAmount::ExactIn(TokenAmount::new(deposited_swap_amount)), None),
                    Operation::Withdraw {
                        asset_id: ft2_asset_id.clone(),
                        amount: WithdrawAmount::PreviousSwapOutput,
                        to: None,
                        rescue_address: None,
                    },
                ],
                "referral_fees": [(user2.id().clone(), user2_fee_fraction)],
            })
            .to_string(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    user2_ft1 += fee_of(deposited_swap_amount, user2_fee_fraction);
    assert_eq!(
        balance(user2_balance.clone(), &ft1_asset_id).await,
        user2_ft1
    );

    let referrers =
        [&user2, &user3, &user4, &user5, &deployer, &user1].map(|referrer| referrer.id().clone());
    for (referral_fees, error) in [
        (
            referrers
                .iter()
                .map(|referrer| (referrer.clone(), FeeFraction::new(1_000)))
                .collect(),
            "At most 5 referrers are allowed",
        ),
        (
            vec![
                (referrers[0].clone(), FeeFraction::new(30_000)),
                (referrers[1].clone(), FeeFraction::new(20_001)),
            ],
            "Referral fees must add up to at most 50000",
        ),
    ] {
        let result = execute(
            vec![ft1_to_ft2(
                SwapRequestAmount::ExactIn(TokenAmount::new(first_swap_amount)),
                None,
            )],
            referral_fees,
        )
        .await
        .unwrap();
        assert!(
            format!("{result:?}").contains(error),
            "Expected {error:?}, got {result:#?}"
        );
    }
    assert_eq!(balance(user2_balance, &ft1_asset_id).await, user2_ft1);
}

#[tokio::test]
async fn test_quote_improvement_fee() {
    let pool_creation_fee = NearToken::from_millinear(10);
    let add_liquidity_ft1 = 1_000_000_000u128;
    let add_liquidity_ft2 = 2_000_000_000u128;
    let trader_ft1 = 500_000_000u128;
    let swap_amount = 10_000_000u128;
    let exact_out_amount = 1_000_000u128;
    let improvement = 1_000u128;

    let wasms = get_compiled_wasms().await;
    let TestContext {
        dex_engine_contract,
        ft1,
        ft2,
        deployer,
        user1,
        user2,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: wasms.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(pool_creation_fee)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    for (ft, amount) in [(&ft1, add_liquidity_ft1), (&ft2, add_liquidity_ft2)] {
        let result = deployer
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(amount),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let result = deployer
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "create_pool".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&CreatePoolArgs {
                            assets: (
                                AssetId::Nep141(ft1.id().clone()),
                                AssetId::Nep141(ft2.id().clone()),
                            ),
                        })
                        .unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([(
                        AssetId::Near,
                        TokenAmount::new(pool_creation_fee.as_yoctonear()),
                    )]),
                },
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "add_liquidity".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([
                        (AssetId::Nep141(ft1.id().clone()), TokenAmount::new(add_liquidity_ft1)),
                        (AssetId::Nep141(ft2.id().clone()), TokenAmount::new(add_liquidity_ft2)),
                    ]),
                },
            ],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(trader_ft1),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(trader_ft1 - 2 * swap_amount),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let unregistered_receiver: AccountId = "unregistered.test.near".parse().unwrap();
    let swap_message =
        Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap());
    let quote_improvement_fee = |quote_expected_amount: u128, receiver: &AccountId| {
        Some(QuoteImprovementFee {
            quote_expected_amount: TokenAmount::new(quote_expected_amount),
            quote_improvement_receiver: receiver.clone(),
        })
    };
    let ft1_to_ft2 = |amount: SwapRequestAmount,
                      constraint: Option<u128>,
                      quote_improvement_fee: Option<QuoteImprovementFee>| {
        Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: swap_message.clone(),
            asset_in: ft1_asset_id.clone(),
            asset_out: ft2_asset_id.clone(),
            amount: SwapOperationAmount::Amount(amount),
            constraint: constraint.map(TokenAmount::new),
            quote_improvement_fee,
        }
    };
    let execute = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({ "operations": operations }))
            .transact()
    };
    let simulate_swap =
        |amount: SwapRequestAmount, quote_improvement_fee: Option<QuoteImprovementFee>| {
            let view = dex_engine_contract
                .view("simulate_swap_simple")
                .args_json(json!({
                    "dex_id": dex_id,
                    "message": swap_message,
                    "trader": user1.id(),
                    "asset_in": ft1_asset_id,
                    "asset_out": ft2_asset_id,
                    "amount": amount,
                    "quote_improvement_fee": quote_improvement_fee,
                }));
            async move {
                let (U128(amount_in), U128(amount_out)) =
                    view.await.unwrap().json::<(U128, U128)>().unwrap();
                (amount_in, amount_out)
            }
        };
    let simulate = |quote_improvement_fee: Option<QuoteImprovementFee>| {
        let simulation = simulate_swap(
            SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
            quote_improvement_fee,
        );
        async move { simulation.await.1 }
    };
    let simulate_exact_out = |quote_improvement_fee: Option<QuoteImprovementFee>| {
        let simulation = simulate_swap(
            SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount)),
            quote_improvement_fee,
        );
        async move { simulation.await.0 }
    };
    let balance_of = |of: &AccountId, asset_id: &AssetId| {
        let dex_engine_contract = dex_engine_contract.clone();
        let of = AccountOrDexId::Account(of.clone());
        let asset_id = asset_id.clone();
        async move {
            get_inner_asset_balance(&dex_engine_contract, of, asset_id)
                .await
                .unwrap()
                .unwrap()
                .0
        }
    };
    let balance = |of: &AccountId| balance_of(of, &ft2_asset_id);

    // The output above the quote goes to the receiver, and the constraint applies to the rest
    let dex_amount_out = simulate(None).await;
    let quoted_amount_out = dex_amount_out - improvement;
    assert_eq!(
        simulate(quote_improvement_fee(quoted_amount_out, user2.id())).await,
        quoted_amount_out
    );
    let result = execute(vec![ft1_to_ft2(
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        Some(quoted_amount_out + 1),
        quote_improvement_fee(quoted_amount_out, user2.id()),
    )])
    .await
    .unwrap();
    assert!(
        format!("{result:?}").contains("Output amount is less than constraint"),
        "Expected the constraint to fail, got {result:#?}"
    );
    let result = execute(vec![ft1_to_ft2(
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        Some(quoted_amount_out),
        quote_improvement_fee(quoted_amount_out, user2.id()),
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    assert!(result.logs().iter().any(|log| log.contains(&format!(
        r#""quote_improvement_fee_paid":["{}","{improvement}"]"#,
        user2.id()
    ))));
    let mut user1_ft2 = quoted_amount_out;
    let mut user2_ft2 = improvement;
    assert_eq!(balance(user1.id()).await, user1_ft2);
    assert_eq!(balance(user2.id()).await, user2_ft2);

    // An output that doesn't beat the quote, or a receiver who didn't register the output
    // asset, leaves the whole output to the trader
    for unpaid_fee in [
        quote_improvement_fee(u128::MAX, user2.id()),
        quote_improvement_fee(0, &unregistered_receiver),
    ] {
        let dex_amount_out = simulate(None).await;
        assert_eq!(simulate(unpaid_fee.clone()).await, dex_amount_out);
        let result = execute(vec![ft1_to_ft2(
            SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
            None,
            unpaid_fee,
        )])
        .await
        .unwrap();
        assert_success(&result).unwrap();
        user1_ft2 += dex_amount_out;
        assert_eq!(balance(user1.id()).await, user1_ft2);
        assert_eq!(balance(user2.id()).await, user2_ft2);
    }

    // Swap advanced pays it the same way
    let dex_amount_out = simulate(None).await;
    let quoted_amount_out = dex_amount_out - improvement;
    let result = execute(vec![Operation::SwapAdvanced {
        asset_in: ft1_asset_id.clone(),
        asset_out: ft2_asset_id.clone(),
        amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
            swap_amount,
        ))),
        constraint: None,
        quote_improvement_fee: quote_improvement_fee(quoted_amount_out, user2.id()),
        options: vec![SwapOption {
            dex_id: dex_id.clone(),
            message: swap_message.clone(),
        }],
        mode: SwapAdvancedMode::FindBest,
    }])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    user1_ft2 += quoted_amount_out;
    user2_ft2 += improvement;
    assert_eq!(balance(user1.id()).await, user1_ft2);
    assert_eq!(balance(user2.id()).await, user2_ft2);

    // A deposit's swap pays it, and the swap's output that the trader withdraws is without it
    let dex_amount_out = simulate(None).await;
    let quoted_amount_out = dex_amount_out - improvement;
    let user1_ft2_in_wallet = || {
        let ft2 = ft2.clone();
        let user1_id = user1.id().clone();
        async move {
            ft2.view("ft_balance_of")
                .args_json(json!({ "account_id": user1_id }))
                .await
                .unwrap()
                .json::<U128>()
                .unwrap()
                .0
        }
    };
    let user1_ft2_in_wallet_before = user1_ft2_in_wallet().await;
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(swap_amount),
            "msg": json!({
                "operations": [
                    ft1_to_ft2(
                        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
                        None,
                        quote_improvement_fee(quoted_amount_out, user2.id()),
                    ),
                    Operation::Withdraw {
                        asset_id: ft2_asset_id.clone(),
                        amount: WithdrawAmount::PreviousSwapOutput,
                        to: None,
                        rescue_address: None,
                    },
                ],
            })
            .to_string(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    user2_ft2 += improvement;
    assert_eq!(
        user1_ft2_in_wallet().await,
        user1_ft2_in_wallet_before + quoted_amount_out
    );
    assert_eq!(balance(user1.id()).await, user1_ft2);
    assert_eq!(balance(user2.id()).await, user2_ft2);

    // Of an exact output, what the swap takes below the quote of the input goes to the
    // receiver, and the constraint applies to the input with it
    let exact_out = SwapRequestAmount::ExactOut(TokenAmount::new(exact_out_amount));
    let dex_amount_in = simulate_exact_out(None).await;
    let quoted_amount_in = dex_amount_in + improvement;
    assert_eq!(
        simulate_exact_out(quote_improvement_fee(quoted_amount_in, user2.id())).await,
        quoted_amount_in
    );
    let result = execute(vec![ft1_to_ft2(
        exact_out,
        Some(quoted_amount_in - 1),
        quote_improvement_fee(quoted_amount_in, user2.id()),
    )])
    .await
    .unwrap();
    assert!(
        format!("{result:?}").contains("Input amount is greater than constraint"),
        "Expected the constraint to fail, got {result:#?}"
    );
    let user1_ft1_before = balance_of(user1.id(), &ft1_asset_id).await;
    let result = execute(vec![ft1_to_ft2(
        exact_out,
        Some(quoted_amount_in),
        quote_improvement_fee(quoted_amount_in, user2.id()),
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    let mut user1_ft1 = user1_ft1_before - quoted_amount_in;
    let mut user2_ft1 = improvement;
    user1_ft2 += exact_out_amount;
    assert_eq!(balance_of(user1.id(), &ft1_asset_id).await, user1_ft1);
    assert_eq!(balance_of(user2.id(), &ft1_asset_id).await, user2_ft1);
    assert_eq!(balance(user1.id()).await, user1_ft2);

    // An input that doesn't beat the quote, or a receiver who didn't register the input asset,
    // leaves the trader paying only what the swap takes
    for unpaid_fee in [
        quote_improvement_fee(0, user2.id()),
        quote_improvement_fee(u128::MAX, &unregistered_receiver),
    ] {
        let dex_amount_in = simulate_exact_out(None).await;
        assert_eq!(simulate_exact_out(unpaid_fee.clone()).await, dex_amount_in);
        let result = execute(vec![ft1_to_ft2(exact_out, None, unpaid_fee)])
            .await
            .unwrap();
        assert_success(&result).unwrap();
        user1_ft1 -= dex_amount_in;
        user1_ft2 += exact_out_amount;
        assert_eq!(balance_of(user1.id(), &ft1_asset_id).await, user1_ft1);
        assert_eq!(balance_of(user2.id(), &ft1_asset_id).await, user2_ft1);
        assert_eq!(balance(user1.id()).await, user1_ft2);
    }

    // A deposit's exact-out swap pays it out of the deposit, which the trader withdraws the
    // rest of
    let quoted_amount_in = simulate_exact_out(None).await + improvement;
    let user1_ft1_in_wallet = || {
        let ft1 = ft1.clone();
        let user1_id = user1.id().clone();
        async move {
            ft1.view("ft_balance_of")
                .args_json(json!({ "account_id": user1_id }))
                .await
                .unwrap()
                .json::<U128>()
                .unwrap()
                .0
        }
    };
    let user1_ft1_in_wallet_before = user1_ft1_in_wallet().await;
    let user1_ft2_in_wallet_before = user1_ft2_in_wallet().await;
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(swap_amount),
            "msg": json!({
                "operations": [
                    ft1_to_ft2(
                        exact_out,
                        Some(quoted_amount_in),
                        quote_improvement_fee(quoted_amount_in, user2.id()),
                    ),
                    Operation::Withdraw {
                        asset_id: ft2_asset_id.clone(),
                        amount: WithdrawAmount::PreviousSwapOutput,
                        to: None,
                        rescue_address: None,
                    },
                    Operation::Withdraw {
                        asset_id: ft1_asset_id.clone(),
                        amount: WithdrawAmount::Full { at_least: None },
                        to: None,
                        rescue_address: None,
                    },
                ],
            })
            .to_string(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    user2_ft1 += improvement;
    assert_eq!(
        user1_ft1_in_wallet().await,
        user1_ft1_in_wallet_before - quoted_amount_in
    );
    assert_eq!(
        user1_ft2_in_wallet().await,
        user1_ft2_in_wallet_before + exact_out_amount
    );
    assert_eq!(balance_of(user1.id(), &ft1_asset_id).await, user1_ft1);
    assert_eq!(balance_of(user2.id(), &ft1_asset_id).await, user2_ft1);
}

#[tokio::test]
async fn test_swap_advanced() {
    let pool_creation_fee = NearToken::from_millinear(10);
    let add_liquidity_ft1 = 1_000_000_000u128;
    let worse_pool_add_liquidity_ft2 = 2_000_000_000u128;
    let better_pool_add_liquidity_ft2 = 3_000_000_000u128;
    let trader_ft1_for_swaps = 500_000_000u128;
    let swap_amount = 1_000_000u128;
    let worse_pool_id = 0u64;
    let better_pool_id = 1u64;
    let missing_pool_id = 2u64;

    let wasms = get_compiled_wasms().await;
    let TestContext {
        dex_engine_contract,
        ft1,
        ft2,
        deployer,
        user1,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: wasms.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };

    #[near(serializers=[borsh])]
    struct GetPoolArgs {
        pool_id: PoolId,
    }

    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());

    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(pool_creation_fee.saturating_mul(2))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    for (ft, amount) in [
        (&ft1, add_liquidity_ft1 * 2),
        (
            &ft2,
            worse_pool_add_liquidity_ft2 + better_pool_add_liquidity_ft2,
        ),
    ] {
        let result = deployer
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(amount),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    // The better pool gives 3 FT2 per FT1, the worse one 2
    for (pool_id, add_liquidity_ft2) in [
        (worse_pool_id, worse_pool_add_liquidity_ft2),
        (better_pool_id, better_pool_add_liquidity_ft2),
    ] {
        let result = deployer
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [
                    Operation::DexCall {
                        dex_id: dex_id.clone(),
                        method: "create_pool".to_string(),
                        args: Base64VecU8(
                            near_sdk::borsh::to_vec(&CreatePoolArgs {
                                assets: (ft1_asset_id.clone(), ft2_asset_id.clone()),
                            })
                            .unwrap(),
                        ),
                        attached_assets: HashMap::from_iter([(
                            AssetId::Near,
                            TokenAmount::new(pool_creation_fee.as_yoctonear()),
                        )]),
                    },
                    Operation::DexCall {
                        dex_id: dex_id.clone(),
                        method: "add_liquidity".to_string(),
                        args: Base64VecU8(
                            near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id }).unwrap(),
                        ),
                        attached_assets: HashMap::from_iter([
                            (ft1_asset_id.clone(), TokenAmount::new(add_liquidity_ft1)),
                            (ft2_asset_id.clone(), TokenAmount::new(add_liquidity_ft2)),
                        ]),
                    },
                ],
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }

    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(trader_ft1_for_swaps + swap_amount),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(trader_ft1_for_swaps),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let option = |pool_id: u64| SwapOption {
        dex_id: dex_id.clone(),
        message: Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id }).unwrap()),
    };
    let swap_advanced = |amount: SwapRequestAmount,
                         constraint: Option<TokenAmount>,
                         pool_ids: &[u64],
                         mode: SwapAdvancedMode| Operation::SwapAdvanced {
        asset_in: ft1_asset_id.clone(),
        asset_out: ft2_asset_id.clone(),
        amount: SwapOperationAmount::Amount(amount),
        constraint,
        quote_improvement_fee: None,
        options: pool_ids.iter().map(|pool_id| option(*pool_id)).collect(),
        mode,
    };
    let execute = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
            }))
            .transact()
    };
    let simulate = |pool_id: u64, amount: SwapRequestAmount| {
        let view = dex_engine_contract
            .view("simulate_swap_simple")
            .args_json(json!({
                "dex_id": dex_id,
                "message": option(pool_id).message,
                "trader": user1.id(),
                "asset_in": ft1_asset_id,
                "asset_out": ft2_asset_id,
                "amount": amount,
            }));
        async move { view.await.unwrap().json::<(U128, U128)>().unwrap() }
    };
    let balance = |asset_id: &AssetId| {
        let dex_engine_contract = dex_engine_contract.clone();
        let of = AccountOrDexId::Account(user1.id().clone());
        let asset_id = asset_id.clone();
        async move {
            get_inner_asset_balance(&dex_engine_contract, of, asset_id)
                .await
                .unwrap()
                .unwrap_or_default()
                .0
        }
    };
    let pool_balances = |pool_id: u64| {
        let view = dex_engine_contract.view("dex_view").args_json(json!({
            "dex_id": dex_id,
            "method": "get_pool",
            "args": BASE64_STANDARD.encode(near_sdk::borsh::to_vec(&GetPoolArgs { pool_id }).unwrap()),
        }));
        async move {
            let pool: Option<SimplePool> =
                near_sdk::borsh::from_slice(&view.await.unwrap().json::<Base64VecU8>().unwrap().0)
                    .unwrap();
            let pool = pool.unwrap();
            (pool.assets.0.balance.get(), pool.assets.1.balance.get())
        }
    };

    // FindBest swaps on the option with the most output, and skips the options that fail
    let worse_pool_before = pool_balances(worse_pool_id).await;
    let result = execute(vec![swap_advanced(
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        None,
        &[worse_pool_id, missing_pool_id, better_pool_id],
        SwapAdvancedMode::FindBest,
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    // (1_000_000 * 3_000_000_000) / (1_000_000_000 + 1_000_000) = 2_997_002
    let expected_output = 2_997_002u128;
    assert_eq!(balance(&ft2_asset_id).await, expected_output);
    assert_eq!(
        pool_balances(better_pool_id).await,
        (
            add_liquidity_ft1 + swap_amount,
            better_pool_add_liquidity_ft2 - expected_output
        )
    );
    assert_eq!(pool_balances(worse_pool_id).await, worse_pool_before);
    assert!(
        result.logs().iter().any(|log| log
            .contains(&format!("Skipping swap option on {dex_id}: "))
            && log.contains("Pool not found")),
        "Expected the missing pool to be skipped, got {:#?}",
        result.logs()
    );
    let mut user1_ft1 = trader_ft1_for_swaps - swap_amount;
    let mut user1_ft2 = expected_output;

    // For an exact output, FindBest swaps on the option that takes the least input
    let (worse_amount_in, _) = simulate(
        worse_pool_id,
        SwapRequestAmount::ExactOut(TokenAmount::new(swap_amount)),
    )
    .await;
    let (better_amount_in, _) = simulate(
        better_pool_id,
        SwapRequestAmount::ExactOut(TokenAmount::new(swap_amount)),
    )
    .await;
    assert!(better_amount_in < worse_amount_in);
    let worse_pool_before = pool_balances(worse_pool_id).await;
    let result = execute(vec![swap_advanced(
        SwapRequestAmount::ExactOut(TokenAmount::new(swap_amount)),
        Some(TokenAmount::new(better_amount_in.0)),
        &[worse_pool_id, better_pool_id],
        SwapAdvancedMode::FindBest,
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    user1_ft1 -= better_amount_in.0;
    user1_ft2 += swap_amount;
    assert_eq!(balance(&ft1_asset_id).await, user1_ft1);
    assert_eq!(balance(&ft2_asset_id).await, user1_ft2);
    assert_eq!(pool_balances(worse_pool_id).await, worse_pool_before);

    // FallbackQueue swaps on the first option that works, even if a later one is better
    let (_, worse_amount_out) = simulate(
        worse_pool_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
    )
    .await;
    let better_pool_before = pool_balances(better_pool_id).await;
    let result = execute(vec![swap_advanced(
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        None,
        &[missing_pool_id, worse_pool_id, better_pool_id],
        SwapAdvancedMode::FallbackQueue,
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    user1_ft1 -= swap_amount;
    user1_ft2 += worse_amount_out.0;
    assert_eq!(balance(&ft1_asset_id).await, user1_ft1);
    assert_eq!(balance(&ft2_asset_id).await, user1_ft2);
    assert_eq!(pool_balances(better_pool_id).await, better_pool_before);

    // FallbackQueue skips the options that don't meet the constraint
    let (_, worse_amount_out) = simulate(
        worse_pool_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
    )
    .await;
    let (_, better_amount_out) = simulate(
        better_pool_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
    )
    .await;
    let worse_pool_before = pool_balances(worse_pool_id).await;
    let result = execute(vec![swap_advanced(
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
        Some(TokenAmount::new(worse_amount_out.0 + 1)),
        &[worse_pool_id, better_pool_id],
        SwapAdvancedMode::FallbackQueue,
    )])
    .await
    .unwrap();
    assert_success(&result).unwrap();
    user1_ft1 -= swap_amount;
    user1_ft2 += better_amount_out.0;
    assert_eq!(balance(&ft1_asset_id).await, user1_ft1);
    assert_eq!(balance(&ft2_asset_id).await, user1_ft2);
    assert_eq!(pool_balances(worse_pool_id).await, worse_pool_before);
    assert!(
        result
            .logs()
            .iter()
            .any(|log| log.contains("Output amount is less than constraint")),
        "Expected the worse pool to be skipped, got {:#?}",
        result.logs()
    );

    // Should fail, without changing balances
    let (_, better_amount_out) = simulate(
        better_pool_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
    )
    .await;
    let unreachable_constraint = Some(TokenAmount::new(better_amount_out.0 + 1));
    for (operation, expected_error) in [
        (
            swap_advanced(
                SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
                None,
                &[],
                SwapAdvancedMode::FindBest,
            ),
            "At least one swap option is required",
        ),
        (
            swap_advanced(
                SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
                None,
                &[missing_pool_id, missing_pool_id],
                SwapAdvancedMode::FindBest,
            ),
            "All swap options failed",
        ),
        (
            swap_advanced(
                SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
                unreachable_constraint,
                &[worse_pool_id, better_pool_id],
                SwapAdvancedMode::FindBest,
            ),
            "Output amount is less than constraint",
        ),
        (
            swap_advanced(
                SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
                unreachable_constraint,
                &[worse_pool_id, better_pool_id],
                SwapAdvancedMode::FallbackQueue,
            ),
            "All swap options failed",
        ),
    ] {
        let result = execute(vec![operation]).await.unwrap();
        assert!(
            format!("{result:?}").contains(expected_error),
            "Expected {expected_error:?}, got {result:#?}"
        );
    }
    assert_eq!(balance(&ft1_asset_id).await, user1_ft1);
    assert_eq!(balance(&ft2_asset_id).await, user1_ft2);

    // SwapAdvanced works with assets transferred with the operations
    let (_, better_amount_out) = simulate(
        better_pool_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(swap_amount)),
    )
    .await;
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(swap_amount),
            "msg": near_sdk::serde_json::to_string(&vec![
                Operation::SwapAdvanced {
                    asset_in: ft1_asset_id.clone(),
                    asset_out: ft2_asset_id.clone(),
                    amount: SwapOperationAmount::EntireBalanceIn,
                    constraint: None,
                    quote_improvement_fee: None,
                    options: vec![option(worse_pool_id), option(better_pool_id)],
                    mode: SwapAdvancedMode::FindBest,
                },
                Operation::Withdraw {
                    asset_id: ft2_asset_id.clone(),
                    amount: WithdrawAmount::PreviousSwapOutput,
                    to: None,
                    rescue_address: None,
                },
            ]).unwrap(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_ft_balance(&user1, ft2.clone(), better_amount_out)
        .await
        .unwrap();
}

async fn code_hash(contract: &Contract) -> [u8; 32] {
    let near_workspaces::ContractState::LocalHash(code_hash) =
        contract.view_account().await.unwrap().contract_state
    else {
        panic!("{} should have code of its own", contract.id());
    };
    code_hash.0
}

/// Adds a custom section to make the code larger
fn with_padding_section(code: &[u8], padding_length: usize) -> Vec<u8> {
    let section_name = b"padding";
    let mut padding_section = vec![section_name.len() as u8];
    padding_section.extend(section_name);
    padding_section.extend(vec![0; padding_length]);
    let custom_section_id = 0;
    let mut padded_code = [code, &[custom_section_id]].concat();
    // The section's length in LEB128
    let mut section_length = padding_section.len();
    loop {
        let low_bits = (section_length & 0x7f) as u8;
        section_length >>= 7;
        if section_length == 0 {
            padded_code.push(low_bits);
            break;
        }
        padded_code.push(low_bits | 0x80);
    }
    padded_code.extend(padding_section);
    padded_code
}

#[tokio::test]
async fn test_deploy_code_chunks() {
    let TestContext {
        dex_engine_contract,
        user1,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;
    let old_code = &get_compiled_wasms().await.contract_wasm;
    // Over the 1.5 MiB that a transaction can have, whatever the size of the engine's code
    let new_code = with_padding_section(old_code, 1_700_000 - old_code.len());
    assert!(new_code.len() > 1_572_864);
    let chunk_size = 700_000;
    let [first_chunk, second_chunk, last_chunk] =
        new_code.chunks(chunk_size).collect::<Vec<_>>()[..]
    else {
        panic!("The new code should take 3 chunks");
    };
    let new_code_hash = near_sdk::env::sha256_array(&new_code);
    let hash_up_to = |end: usize| near_sdk::env::sha256_array(&new_code[..end]);
    let store_chunk = |offset: usize, chunk: &[u8], code_hash_so_far: [u8; 32]| {
        dex_engine_contract
            .call("store_code_chunk")
            .args_borsh((offset as u32, chunk.to_vec(), code_hash_so_far))
            .max_gas()
            .transact()
    };
    let deploy = |offset: usize, last_chunk: &[u8], code_hash: [u8; 32], then_call: &str| {
        dex_engine_contract
            .call("deploy_code_chunks")
            .args_borsh((
                offset as u32,
                last_chunk.to_vec(),
                code_hash,
                then_call.to_string(),
                b"{}".to_vec(),
            ))
            .max_gas()
            .transact()
    };
    let old_code_hash = code_hash(&dex_engine_contract).await;
    let old_storage_usage = dex_engine_contract
        .view_account()
        .await
        .unwrap()
        .storage_usage;

    // Only the engine's account can store chunks
    let result = user1
        .call(dex_engine_contract.id(), "store_code_chunk")
        .args_borsh((0u32, first_chunk.to_vec(), hash_up_to(chunk_size)))
        .max_gas()
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("is private"), "{result:?}");

    // A chunk with a wrong hash isn't stored
    let result = store_chunk(0, first_chunk, [0; 32]).await.unwrap();
    assert!(
        format!("{result:?}")
            .contains("The code stored so far doesn't have the hash it should have"),
        "{result:?}"
    );
    let result = store_chunk(chunk_size, second_chunk, hash_up_to(2 * chunk_size))
        .await
        .unwrap();
    assert!(
        format!("{result:?}")
            .contains("Only 0 bytes of the code are stored, so a chunk can't start at byte 700000"),
        "{result:?}"
    );

    // A chunk sent again replaces itself
    for (offset, chunk) in [
        (0, first_chunk),
        (chunk_size, second_chunk),
        (chunk_size, second_chunk),
    ] {
        let result = store_chunk(offset, chunk, hash_up_to(offset + chunk.len()))
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }

    // Code with a wrong hash isn't deployed
    let result = deploy(2 * chunk_size, last_chunk, [0; 32], "is_paused")
        .await
        .unwrap();
    assert!(
        format!("{result:?}")
            .contains("The code stored so far doesn't have the hash it should have"),
        "{result:?}"
    );

    // If the call fails, the old code stays, and the uploaded code is gone
    let result = deploy(2 * chunk_size, last_chunk, new_code_hash, "no_such_method")
        .await
        .unwrap();
    assert!(result.is_failure(), "{result:?}");
    assert_eq!(code_hash(&dex_engine_contract).await, old_code_hash);
    let result = deploy(2 * chunk_size, last_chunk, new_code_hash, "is_paused")
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains(
            "Only 0 bytes of the code are stored, so a chunk can't start at byte 1400000"
        ),
        "{result:?}"
    );

    // NEAR deploys code that doesn't compile, but the call fails
    let broken_code = [b"\0asm".as_slice(), &[0xff; 100]].concat();
    let broken_code_hash = near_sdk::env::sha256_array(&broken_code);
    let result = deploy(0, &broken_code, broken_code_hash, "is_paused")
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("CompilationError"),
        "{result:?}"
    );
    assert_eq!(code_hash(&dex_engine_contract).await, old_code_hash);
    assert!(!is_paused(&dex_engine_contract).await.unwrap());

    // Offset 0 starts over, and then_call gets then_call_args
    let result = store_chunk(0, &broken_code, broken_code_hash)
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deploy_code_in_chunks(
        &dex_engine_contract,
        &new_code,
        chunk_size,
        "storage_balance_of",
        json!({ "account_id": user1.id() }).to_string().as_bytes(),
    )
    .await;
    assert_success(&result).unwrap();
    println!(
        "Deployed {} bytes from chunks of {chunk_size} bytes with {:.1} TGas",
        new_code.len(),
        result.total_gas_burnt.as_gas() as f64 / 1e12
    );
    let storage_balance = get_storage_balance(&dex_engine_contract, user1.id())
        .await
        .unwrap();
    assert!(storage_balance.is_some());
    assert_eq!(
        result.json::<near_sdk::serde_json::Value>().unwrap(),
        near_sdk::serde_json::to_value(storage_balance).unwrap()
    );
    assert_eq!(code_hash(&dex_engine_contract).await, new_code_hash);
    assert!(!is_paused(&dex_engine_contract).await.unwrap());
    // Nothing stays in storage
    assert_eq!(
        dex_engine_contract
            .view_account()
            .await
            .unwrap()
            .storage_usage,
        old_storage_usage + (new_code.len() - old_code.len()) as u64
    );
}

/// The gas balance of a gas key of the dex engine, or None if it doesn't exist
async fn gas_key_balance(
    sandbox: &Worker<Sandbox>,
    dex_engine_contract: &Contract,
    key: &SecretKey,
) -> Option<NearToken> {
    let response = sandbox_rpc_client(sandbox)
        .call(methods::query::RpcQueryRequest {
            block_reference: BlockReference::Finality(Finality::None),
            request: QueryRequest::ViewAccessKey {
                account_id: dex_engine_contract.id().clone(),
                public_key: key.public_key(),
            },
        })
        .await;
    match response {
        Ok(response) => {
            let QueryResponseKind::AccessKey(AccessKeyView {
                permission: AccessKeyPermissionView::GasKeyFunctionCall { balance, .. },
                ..
            }) = response.kind
            else {
                panic!("{} is not a gas key", key.public_key());
            };
            Some(balance)
        }
        Err(JsonRpcError::ServerError(JsonRpcServerError::HandlerError(
            RpcQueryError::UnknownAccessKey { .. },
        ))) => None,
        Err(err) => panic!("{err}"),
    }
}

/// Wait for a transaction sent with `transact_async`, asking again when the
/// sandbox is too busy to answer, as it is after many receipts at once
async fn wait_for_transaction(transaction: TransactionStatus) -> ExecutionFinalResult {
    for _ in 0..100 {
        match transaction.status().await {
            Ok(std::task::Poll::Ready(result)) => return result,
            Ok(std::task::Poll::Pending) => {}
            Err(err) => println!("Asking again after: {err}"),
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    panic!("Transaction didn't finish");
}

#[tokio::test]
async fn test_oracle() {
    let rate = 2u128;
    let request = b"rate of the swap".to_vec();
    let dex_ft2_liquidity = 1_000_000_000_000_000_000_000_000_000u128;
    let user1_ft1 = 1_000_000u128;
    let ft1_deposit = 1_000u128;
    let swap_amount = 100u128;
    let near_deposit = NearToken::from_near(1);
    let oracle_key_deposit = NearToken::from_near(2);
    let top_up_amount = NearToken::from_millinear(500);
    let max_gas_cost = NearToken::from_millinear(100);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user3,
        user4,
        deployer,
        ft1,
        ft2,
        ..
    } = setup_test_environment_on_own_sandbox(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let storage_usage = || async {
        dex_engine_contract
            .view_account()
            .await
            .unwrap()
            .storage_usage
    };

    // The dex pays swaps at the oracle's rate with ft2, and user1 has ft1
    let result = deployer
        .call(ft2.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(dex_ft2_liquidity),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "transfer_asset")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "to": AccountOrDexId::Dex(dex_id.clone()),
            "asset_id": ft2_asset_id.clone(),
            "amount": U128(dex_ft2_liquidity),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(user1_ft1),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let storage_available = async |account: &near_workspaces::Account| {
        get_storage_balance(&dex_engine_contract, account.id())
            .await
            .unwrap()
            .unwrap()
            .available
    };
    let storage_usage_before = storage_usage().await;
    let user3_storage_available_before = storage_available(&user3).await;
    let oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        oracle_key_deposit,
    )
    .await;
    let oracle_key_balance = gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key)
        .await
        .unwrap();
    let oracle_key_storage_cost = oracle_key_deposit.saturating_sub(oracle_key_balance);
    let fee_receiver_storage_cost =
        user3_storage_available_before.saturating_sub(storage_available(&user3).await);
    assert!(!fee_receiver_storage_cost.is_zero());
    // The deposit pays exactly for the storage that the key takes, and the storage balance of
    // its fee receiver for the record of it
    assert_eq!(
        oracle_key_storage_cost.saturating_add(fee_receiver_storage_cost),
        near_sdk::env::storage_byte_cost()
            .saturating_mul((storage_usage().await - storage_usage_before) as u128)
    );

    // The oracle's fees are tested in test_oracle_fees
    let result = set_oracle_fees(
        &dex_engine_contract,
        &user3,
        &oracle_key,
        &[(AssetId::Near, 0), (ft1_asset_id.clone(), 0)],
    )
    .await;
    assert_success(&result).unwrap();

    let oracle_request_paid_in = |fee_asset: AssetId, request: Vec<u8>| Operation::OracleRequest {
        oracle_key: oracle_key_handle(&oracle_key),
        dex_id: dex_id.clone(),
        request: Base64VecU8(request),
        fee: (fee_asset, TokenAmount::ZERO),
        swap: None,
        rescue_address: None,
    };
    let oracle_request = |request: Vec<u8>| oracle_request_paid_in(ft1_asset_id.clone(), request);
    let oracle_rate_swap =
        |asset_in: AssetId, asset_out: AssetId, amount: u128| Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: Base64VecU8(
                near_sdk::borsh::to_vec(&SwapMessage::OracleRate {
                    oracle_key: oracle_key_handle(&oracle_key),
                    request: request.clone(),
                })
                .unwrap(),
            ),
            asset_in,
            asset_out,
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                amount,
            ))),
            constraint: None,
            quote_improvement_fee: None,
        };
    let withdraw_swap_output = |asset_id: AssetId| Operation::Withdraw {
        asset_id,
        amount: WithdrawAmount::PreviousSwapOutput,
        to: None,
        rescue_address: None,
    };
    let execute_operations = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
            }))
    };
    // The fee of a deposit's oracle request is in the deposited asset
    let deposit_near = |mut operations: Vec<Operation>| {
        if let Some(Operation::OracleRequest { fee, .. }) = operations.first_mut() {
            fee.0 = AssetId::Near;
        }
        user1
            .call(dex_engine_contract.id(), "deposit_near")
            .max_gas()
            .deposit(near_deposit)
            .args_json(json!({
                "operations": operations,
            }))
    };
    let deposit_ft1 = |operations: Vec<Operation>| {
        user1
            .call(ft1.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(ft1_deposit),
                "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
            }))
    };
    let rate_response = near_sdk::borsh::to_vec(&rate).unwrap();
    let respond =
        |oracle_key: &SecretKey, request: &[u8], response: Vec<u8>, nonces: Vec<Base64VecU8>| {
            let request_hash = Base58CryptoHash::from(near_sdk::env::sha256_array(request));
            let oracle_key = oracle_key.clone();
            let sandbox = &sandbox;
            let dex_engine_contract = &dex_engine_contract;
            async move {
                call_engine_with_gas_key(
                    sandbox,
                    dex_engine_contract,
                    &oracle_key,
                    "oracle_respond",
                    json!({
                        "request_hash": request_hash,
                        "response": Base64VecU8(response),
                        "nonces": nonces,
                    }),
                )
                .await
            }
        };

    // Without a request, the oracle has nothing to respond to
    let result = execute_operations(vec![oracle_rate_swap(
        ft1_asset_id.clone(),
        ft2_asset_id.clone(),
        swap_amount,
    )])
    .transact()
    .await
    .unwrap();
    assert!(format!("{result:?}").contains("Oracle didn't respond"));

    // A swap at the rate the oracle responds with
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft1_deposit),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let waiting = execute_operations(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(ft1_asset_id.clone(), ft2_asset_id.clone(), swap_amount),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = waiting.await.unwrap();
    assert_success(&result).unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        ft1_asset_id.clone(),
        Some(U128(ft1_deposit - swap_amount)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        ft2_asset_id.clone(),
        Some(U128(swap_amount * rate)),
    )
    .await
    .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        ft2_asset_id.clone(),
        Some(U128(dex_ft2_liquidity - swap_amount * rate)),
    )
    .await
    .unwrap();
    let mut user1_ft1_wallet = user1_ft1 - ft1_deposit;
    let mut ft1_in_custody = ft1_deposit;
    let mut ft2_in_custody = dex_ft2_liquidity;

    // Deposits wait for the same request, and one response lets both of them run
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(
            AssetId::Near,
            ft2_asset_id.clone(),
            near_deposit.as_yoctonear(),
        ),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(ft1_asset_id.clone(), ft2_asset_id.clone(), ft1_deposit),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(
        &sandbox,
        &[&waiting_near_deposit, &waiting_ft_deposit],
        &request,
    )
    .await;
    // Held deposits stay in custody while they wait
    assert_total_in_custody(
        &dex_engine_contract,
        AssetId::Near,
        Some(U128(near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();
    assert_total_in_custody(
        &dex_engine_contract,
        ft1_asset_id.clone(),
        Some(U128(ft1_in_custody + ft1_deposit)),
    )
    .await
    .unwrap();
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    // The deposits say that they used everything
    let result = executed(&sandbox, waiting_near_deposit).await;
    assert_success(&result).unwrap();
    assert!(result.raw_bytes().unwrap().is_empty());
    let result = executed(&sandbox, waiting_ft_deposit).await;
    assert_success(&result).unwrap();
    assert_eq!(result.json::<U128>().unwrap(), U128(ft1_deposit));
    user1_ft1_wallet -= ft1_deposit;
    ft1_in_custody += ft1_deposit;
    ft2_in_custody -= (near_deposit.as_yoctonear() + ft1_deposit) * rate;
    let user1_ft2_wallet = (near_deposit.as_yoctonear() + ft1_deposit) * rate;
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_ft_balance(&user1, ft2.clone(), U128(user1_ft2_wallet))
        .await
        .unwrap();
    assert_inner_asset_balance(
        &dex_engine_contract,
        AccountOrDexId::Dex(dex_id.clone()),
        AssetId::Near,
        Some(U128(near_deposit.as_yoctonear())),
    )
    .await
    .unwrap();
    let assert_custody = |near: u128, ft1_amount: u128, ft2_amount: u128| {
        let dex_engine_contract = &dex_engine_contract;
        let ft1_asset_id = ft1_asset_id.clone();
        let ft2_asset_id = ft2_asset_id.clone();
        async move {
            assert_total_in_custody(dex_engine_contract, AssetId::Near, Some(U128(near)))
                .await
                .unwrap();
            assert_total_in_custody(dex_engine_contract, ft1_asset_id, Some(U128(ft1_amount)))
                .await
                .unwrap();
            assert_total_in_custody(dex_engine_contract, ft2_asset_id, Some(U128(ft2_amount)))
                .await
                .unwrap();
        }
    };
    let near_in_custody = near_deposit.as_yoctonear();
    assert_custody(near_in_custody, ft1_in_custody, ft2_in_custody).await;

    // Deposits are refunded if the operations after the response fail
    // Swaps more than the deposit
    let failing_swap = |asset_in: AssetId, deposit: u128| {
        oracle_rate_swap(asset_in, ft2_asset_id.clone(), deposit + 1)
    };
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(request.clone()),
        failing_swap(AssetId::Near, near_deposit.as_yoctonear()),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(vec![
        oracle_request(request.clone()),
        failing_swap(ft1_asset_id.clone(), ft1_deposit),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    // Swaps more than the ft1 that the user has on the engine
    let waiting_without_deposit = execute_operations(vec![
        oracle_request(request.clone()),
        failing_swap(ft1_asset_id.clone(), ft1_deposit - swap_amount),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(
        &sandbox,
        &[
            &waiting_near_deposit,
            &waiting_ft_deposit,
            &waiting_without_deposit,
        ],
        &request,
    )
    .await;
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    // The deposits said that they used everything, and refund themselves once the operations fail
    for (waiting, returned) in [
        (waiting_near_deposit, Vec::new()),
        (
            waiting_ft_deposit,
            json!(U128(ft1_deposit)).to_string().into_bytes(),
        ),
    ] {
        let result = executed(&sandbox, waiting).await;
        assert!(format!("{result:?}").contains("Not enough input balance in anonymous assets"));
        let refund_gas = result
            .receipt_outcomes()
            .iter()
            .find(|outcome| {
                outcome
                    .logs
                    .iter()
                    .any(|log| log == "Operations after the oracle request failed")
            })
            .expect("No receipt logged that the operations failed")
            .gas_burnt;
        println!("Refunded after failed operations with {refund_gas}");
        assert!(refund_gas < GAS_FOR_AFTER_ORACLE_OPERATIONS);
        assert_eq!(result.raw_bytes().unwrap(), returned);
    }
    // With nothing to refund, the transaction fails as the operations did
    let result = waiting_without_deposit.await.unwrap();
    assert!(result.is_failure());
    assert!(format!("{result:?}").contains("Insufficient balance"));
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert!(
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await)
            < max_gas_cost
    );
    assert_custody(near_in_custody, ft1_in_custody, ft2_in_custody).await;

    // Deposits are refunded if the contract is paused while they wait
    let pauser = create_pauser(&sandbox).await;
    let waiting = deposit_ft1(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(ft1_asset_id.clone(), ft2_asset_id.clone(), ft1_deposit),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    set_paused(&dex_engine_contract, &pauser, true).await;
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = executed(&sandbox, waiting).await;
    assert!(format!("{result:?}").contains("Contract is paused"));
    set_paused(&dex_engine_contract, &pauser, false).await;
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_custody(near_in_custody, ft1_in_custody, ft2_in_custody).await;

    // Deposits are refunded if the oracle doesn't respond in time, and only the
    // oracle that was asked can respond
    let other_oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user4,
        KeyType::ED25519,
        NearToken::from_near(1),
    )
    .await;
    let storage_usage_before = storage_usage().await;
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(
            AssetId::Near,
            ft2_asset_id.clone(),
            near_deposit.as_yoctonear(),
        ),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(vec![
        oracle_request(request.clone()),
        oracle_rate_swap(ft1_asset_id.clone(), ft2_asset_id.clone(), ft1_deposit),
        withdraw_swap_output(ft2_asset_id.clone()),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_without_deposit = execute_operations(vec![oracle_request(request.clone())])
        .transact_async()
        .await
        .unwrap();
    let waiting_operations = waiting_for_oracle_request(
        &sandbox,
        &[
            &waiting_near_deposit,
            &waiting_ft_deposit,
            &waiting_without_deposit,
        ],
        &request,
    )
    .await;
    // Responses of another oracle, or to another request, are for nothing
    let outcome = respond(
        &other_oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations.clone(),
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let outcome = respond(
        &oracle_key,
        b"another request",
        rate_response.clone(),
        waiting_operations.clone(),
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let outcome = respond(
        &oracle_key,
        &request,
        vec![0; MAX_ORACLE_RESPONSE_BYTES + 1],
        waiting_operations.clone(),
    )
    .await;
    assert!(format!("{outcome:?}").contains(&format!(
        "Response is more than {MAX_ORACLE_RESPONSE_BYTES} bytes"
    )));
    sandbox.fast_forward(250).await.unwrap();
    for waiting in [waiting_near_deposit, waiting_ft_deposit] {
        let result = executed(&sandbox, waiting).await;
        assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    }
    let result = waiting_without_deposit.await.unwrap();
    assert!(result.is_failure());
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    // Too late, so it's for nothing
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert!(
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await)
            < max_gas_cost
    );
    assert_custody(near_in_custody, ft1_in_custody, ft2_in_custody).await;
    assert_eq!(storage_usage().await, storage_usage_before);
    wait_for_blocks(&sandbox, 3).await;
    assert_untracked_near(&dex_engine_contract).await.unwrap();

    // Requests that aren't allowed
    let result = execute_operations(vec![
        Operation::RegisterAssets {
            asset_ids: vec![AssetId::Near],
            r#for: None,
        },
        oracle_request(request.clone()),
    ])
    .transact()
    .await
    .unwrap();
    assert!(format!("{result:?}").contains("Only the first operation can be an oracle request"));
    let storage_usage_before = storage_usage().await;
    let result = execute_operations(vec![
        oracle_request(request.clone()),
        oracle_request(request.clone()),
    ])
    .transact()
    .await
    .unwrap();
    assert!(format!("{result:?}").contains("Only the first operation can be an oracle request"));
    assert_eq!(storage_usage().await, storage_usage_before);
    let result = execute_operations(vec![oracle_request(vec![0; MAX_ORACLE_REQUEST_BYTES + 1])])
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains(&format!(
        "Request is more than {MAX_ORACLE_REQUEST_BYTES} bytes"
    )));
    // The gas of refunding a held deposit is paid for up front
    let storage_usage_before = storage_usage().await;
    let result = deposit_near(vec![oracle_request(request.clone())])
        .gas(GAS_FOR_AFTER_ORACLE_OPERATIONS)
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());
    assert_eq!(storage_usage().await, storage_usage_before);

    // Any number of operations wait for the same request, and the oracle
    // responds to them in as many calls as it needs
    let storage_usage_before = storage_usage().await;
    let wait_for_request =
        || execute_operations(vec![oracle_request(request.clone())]).gas(Gas::from_tgas(40));
    let mut waiting_first = Vec::new();
    let mut waiting_later = Vec::new();
    for _ in 0..10 {
        waiting_first.push(wait_for_request().transact_async().await.unwrap());
        waiting_later.push(wait_for_request().transact_async().await.unwrap());
    }
    let waiting_operations_first = waiting_for_oracle_request(
        &sandbox,
        &waiting_first.iter().collect::<Vec<_>>(),
        &request,
    )
    .await;
    let waiting_operations_later = waiting_for_oracle_request(
        &sandbox,
        &waiting_later.iter().collect::<Vec<_>>(),
        &request,
    )
    .await;
    // The engine stores nothing for operations while they wait
    assert_eq!(storage_usage().await, storage_usage_before);
    // Responding to the same operations again before they run is for nothing
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        [waiting_operations_first.clone(), waiting_operations_first].concat(),
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    for waiting in waiting_first {
        let result = wait_for_transaction(waiting).await;
        assert_success(&result).unwrap();
    }
    for waiting in &waiting_later {
        assert!(waiting.status().await.unwrap().is_pending());
    }
    let outcome = respond(
        &oracle_key,
        &request,
        rate_response.clone(),
        waiting_operations_later,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    for waiting in waiting_later {
        let result = wait_for_transaction(waiting).await;
        assert_success(&result).unwrap();
    }
    assert_eq!(storage_usage().await, storage_usage_before);

    // The largest request and response
    let largest_request = vec![1; MAX_ORACLE_REQUEST_BYTES];
    let waiting = execute_operations(vec![oracle_request(largest_request.clone())])
        .transact_async()
        .await
        .unwrap();
    let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &largest_request).await;
    let outcome = respond(
        &oracle_key,
        &largest_request,
        vec![2; MAX_ORACLE_RESPONSE_BYTES],
        nonces,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = wait_for_transaction(waiting).await;
    assert_success(&result).unwrap();

    // Only the key that signs the transaction can be added
    let result = user3
        .call(dex_engine_contract.id(), "create_oracle_key")
        .max_gas()
        .deposit(oracle_key_deposit)
        .args_json(json!({
            "oracle_key": SecretKey::from_random(KeyType::ED25519).public_key(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}")
            .contains("The transaction that creates an oracle key must be signed with it")
    );

    // The same key can't be added again, and the whole deposit is refunded
    let user3_near_before = near_balance_after_refunds(&sandbox, &user3).await;
    let result = signing_with(&user3, &oracle_key)
        .call(dex_engine_contract.id(), "create_oracle_key")
        .max_gas()
        .deposit(oracle_key_deposit)
        .args_json(json!({
            "oracle_key": oracle_key.public_key(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());
    assert!(
        user3_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user3).await)
            < oracle_key_storage_cost
    );

    // Anyone can top up an oracle key, and only oracle keys
    let balance_before = gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key)
        .await
        .unwrap();
    let result = user4
        .call(dex_engine_contract.id(), "top_up_oracle_key")
        .max_gas()
        .deposit(top_up_amount)
        .args_json(json!({
            "oracle_key": oracle_key.public_key(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key).await,
        Some(balance_before.saturating_add(top_up_amount))
    );
    let user4_near_before = near_balance_after_refunds(&sandbox, &user4).await;
    let result = user4
        .call(dex_engine_contract.id(), "top_up_oracle_key")
        .max_gas()
        .deposit(top_up_amount)
        .args_json(json!({
            "oracle_key": SecretKey::from_random(KeyType::ED25519).public_key(),
        }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());
    assert!(
        user4_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user4).await)
            < max_gas_cost
    );

    // Deleting a key would burn more than 1 NEAR of its gas balance
    let outcome = call_engine_with_gas_key(
        &sandbox,
        &dex_engine_contract,
        &oracle_key,
        "remove_oracle_key",
        json!({
            "receiver_id": user4.id(),
        }),
    )
    .await;
    assert!(format!("{outcome:?}").contains("Failed to remove the oracle key"));
    assert!(
        gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key)
            .await
            .is_some()
    );

    // An oracle removes its key, and the NEAR that paid for its storage goes back, as does the
    // storage balance of its fee receiver that paid for the record of it
    let storage_usage_before = storage_usage().await;
    let user3_storage_available_before = storage_available(&user3).await;
    let small_oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        // Enough to prepay the gas of a transaction, and less than 1 NEAR
        oracle_key_storage_cost.saturating_add(NearToken::from_millinear(500)),
    )
    .await;
    let user4_near_before = near_balance_after_refunds(&sandbox, &user4).await;
    let outcome = call_engine_with_gas_key(
        &sandbox,
        &dex_engine_contract,
        &small_oracle_key,
        "remove_oracle_key",
        json!({
            "receiver_id": user4.id(),
        }),
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    assert_eq!(
        gas_key_balance(&sandbox, &dex_engine_contract, &small_oracle_key).await,
        None
    );
    assert_eq!(storage_usage().await, storage_usage_before);
    assert_eq!(
        storage_available(&user3).await,
        user3_storage_available_before
    );
    assert_near_balance(
        &user4,
        user4_near_before.saturating_add(oracle_key_storage_cost),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_oracle_key_types() {
    let request = b"request to an oracle".to_vec();
    // Less than the 1 NEAR of gas balance that deleting a key can burn
    let oracle_key_deposit = NearToken::from_near(1);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user3,
        user4,
        deployer,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        register_assets_for_all: true,
        ..Default::default()
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let storage_usage = || async {
        dex_engine_contract
            .view_account()
            .await
            .unwrap()
            .storage_usage
    };

    let storage_available = async |account: &near_workspaces::Account| {
        get_storage_balance(&dex_engine_contract, account.id())
            .await
            .unwrap()
            .unwrap()
            .available
    };
    for key_type in [KeyType::ED25519, KeyType::SECP256K1, KeyType::MLDSA65] {
        let storage_usage_before = storage_usage().await;
        let user3_storage_available_before = storage_available(&user3).await;
        let oracle_key =
            create_oracle_key(&dex_engine_contract, &user3, key_type, oracle_key_deposit).await;
        let oracle_key_storage_cost = oracle_key_deposit.saturating_sub(
            gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key)
                .await
                .unwrap(),
        );
        let fee_receiver_storage_cost =
            user3_storage_available_before.saturating_sub(storage_available(&user3).await);
        // The deposit pays exactly for the storage that the key takes, and the storage balance
        // of its fee receiver for the record of it
        assert_eq!(
            oracle_key_storage_cost.saturating_add(fee_receiver_storage_cost),
            near_sdk::env::storage_byte_cost()
                .saturating_mul((storage_usage().await - storage_usage_before) as u128),
            "{key_type}"
        );
        let result = set_oracle_fees(
            &dex_engine_contract,
            &user3,
            &oracle_key,
            &[(AssetId::Near, 0)],
        )
        .await;
        assert_success(&result).unwrap();

        // The key responds as the oracle that the operations wait for
        let waiting = user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [Operation::OracleRequest {
                    oracle_key: oracle_key_handle(&oracle_key),
                    dex_id: dex_id.clone(),
                    request: Base64VecU8(request.clone()),
                    fee: (AssetId::Near, TokenAmount::ZERO),
                    swap: None,
                    rescue_address: None,
                }],
            }))
            .transact_async()
            .await
            .unwrap();
        let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
        let outcome = call_engine_with_gas_key(
            &sandbox,
            &dex_engine_contract,
            &oracle_key,
            "oracle_respond",
            json!({
                "request_hash": Base58CryptoHash::from(near_sdk::env::sha256_array(&request)),
                "response": Base64VecU8(b"response".to_vec()),
                "nonces": nonces,
            }),
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
        let result = wait_for_transaction(waiting).await;
        assert_success(&result).unwrap();

        // The key removes itself, and the NEAR that paid for its storage goes back
        let user4_near_before = near_balance_after_refunds(&sandbox, &user4).await;
        let outcome = call_engine_with_gas_key(
            &sandbox,
            &dex_engine_contract,
            &oracle_key,
            "remove_oracle_key",
            json!({
                "receiver_id": user4.id(),
            }),
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
        assert_eq!(
            gas_key_balance(&sandbox, &dex_engine_contract, &oracle_key).await,
            None
        );
        assert_eq!(storage_usage().await, storage_usage_before);
        assert_near_balance(
            &user4,
            user4_near_before.saturating_add(oracle_key_storage_cost),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn test_signed_oracle_response() {
    let rate = 2u128;
    let request = b"rate of the swap".to_vec();
    let user1_ft1 = 1_000u128;
    let swap_amount = 100u128;
    let oracle_ft2 = 1_000_000u128;
    let oracle_key_deposit = NearToken::from_near(1);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user3,
        user4,
        deployer,
        ft1,
        ft2,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let chain_id = sandbox.status().await.unwrap().chain_id;
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let rate_response = near_sdk::borsh::to_vec(&rate).unwrap();
    let swap_output = swap_amount * rate;

    // user1 swaps ft1 on the dex at the oracle's rate, and the oracle, whose fees user3 takes,
    // has the ft2 that the dex pays it with
    for (receiver, token, amount) in [(&user1, &ft1, user1_ft1), (&user3, &ft2, oracle_ft2)] {
        let result = deployer
            .call(token.id(), "ft_transfer")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": receiver.id(),
                "amount": U128(amount),
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(user1_ft1),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    let mut user1_ft1_balance = user1_ft1;
    let mut user1_ft2_balance = 0;
    let mut oracle_ft2_wallet = oracle_ft2;
    for key_type in [KeyType::ED25519, KeyType::SECP256K1, KeyType::MLDSA65] {
        let oracle_key =
            create_oracle_key(&dex_engine_contract, &user3, key_type, oracle_key_deposit).await;
        let result = set_oracle_fees(
            &dex_engine_contract,
            &user3,
            &oracle_key,
            &[(ft1_asset_id.clone(), 0)],
        )
        .await;
        assert_success(&result).unwrap();
        let respond_signed_by = |signer: &SecretKey, nonces: Vec<Base64VecU8>| {
            respond_to_oracle_request(
                &oracle_key,
                signer,
                &chain_id,
                dex_engine_contract.id(),
                &request,
                rate_response.clone(),
                nonces,
            )
        };
        // The oracle deposits what the dex pays the swap with in the transfer call that responds
        let deliver_and_respond = |respond: Operation| {
            user3
                .call(ft2.id(), "ft_transfer_call")
                .max_gas()
                .deposit(NearToken::from_yoctonear(1))
                .args_json(json!({
                    "receiver_id": dex_engine_contract.id(),
                    "amount": U128(swap_output),
                    "msg": near_sdk::serde_json::to_string(&[
                        Operation::TransferAsset {
                            to: AccountOrDexId::Dex(dex_id.clone()),
                            asset_id: ft2_asset_id.clone(),
                            amount: TokenAmount::new(swap_output),
                        },
                        respond,
                    ])
                    .unwrap(),
                }))
        };

        // The dex has no ft2 to pay the swap with until the oracle responds
        let waiting = user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [
                    Operation::OracleRequest {
                        oracle_key: oracle_key_handle(&oracle_key),
                        dex_id: dex_id.clone(),
                        request: Base64VecU8(request.clone()),
                        fee: (ft1_asset_id.clone(), TokenAmount::ZERO),
                        swap: None,
                        rescue_address: None,
                    },
                    Operation::SwapSimple {
                        dex_id: dex_id.clone(),
                        message: Base64VecU8(
                            near_sdk::borsh::to_vec(&SwapMessage::OracleRate {
                                oracle_key: oracle_key_handle(&oracle_key),
                                request: request.clone(),
                            })
                            .unwrap(),
                        ),
                        asset_in: ft1_asset_id.clone(),
                        asset_out: ft2_asset_id.clone(),
                        amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(
                            TokenAmount::new(swap_amount),
                        )),
                        constraint: None,
                        quote_improvement_fee: None,
                    },
                ],
            }))
            .transact_async()
            .await
            .unwrap();
        let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;

        // Only the oracle's key can sign its response, and anyone can deliver it
        let forger_key = SecretKey::from_random(key_type);
        let result = user4
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [respond_signed_by(&forger_key, nonces.clone())],
            }))
            .transact()
            .await
            .unwrap();
        assert!(
            format!("{result:?}").contains("Oracle response signature verification failed"),
            "{key_type}: {result:?}"
        );
        let result = deliver_and_respond(respond_signed_by(&oracle_key, nonces.clone()))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
        oracle_ft2_wallet -= swap_output;
        let result = wait_for_transaction(waiting).await;
        assert_success(&result).unwrap();
        user1_ft1_balance -= swap_amount;
        user1_ft2_balance += swap_output;
        assert_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            ft1_asset_id.clone(),
            Some(U128(user1_ft1_balance)),
        )
        .await
        .unwrap();
        assert_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            ft2_asset_id.clone(),
            Some(U128(user1_ft2_balance)),
        )
        .await
        .unwrap();
        assert_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Dex(dex_id.clone()),
            ft2_asset_id.clone(),
            Some(U128(0)),
        )
        .await
        .unwrap();

        // A response that resumes nothing fails the transfer call, which refunds the deposit
        let result = deliver_and_respond(respond_signed_by(&oracle_key, nonces))
            .transact()
            .await
            .unwrap();
        assert!(
            format!("{result:?}").contains("wait for the response"),
            "{key_type}: {result:?}"
        );
        assert_ft_balance(&user3, ft2.clone(), U128(oracle_ft2_wallet))
            .await
            .unwrap();
        assert_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Dex(dex_id.clone()),
            ft2_asset_id.clone(),
            Some(U128(0)),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn test_oracle_fees() {
    let rate = 2u128;
    let request = b"rate of the swap".to_vec();
    let dex_ft2_liquidity = 1_000_000_000_000_000_000_000_000_000u128;
    let user1_ft1 = 1_000_000u128;
    let ft1_deposit = 1_000u128;
    let swap_amount = 100u128;
    let near_deposit = NearToken::from_near(1).as_yoctonear();
    let near_fee = NearToken::from_millinear(1).as_yoctonear();
    let ft1_fee = 3u128;
    let max_gas_cost = NearToken::from_millinear(100);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user3,
        user4,
        deployer,
        ft1,
        ft2,
        ..
    } = setup_test_environment_on_own_sandbox(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());

    // The dex pays swaps at the oracle's rate with ft2, and user1 has ft1 in its wallet and on
    // the engine
    let result = deployer
        .call(ft2.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(dex_ft2_liquidity),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "transfer_asset")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "to": AccountOrDexId::Dex(dex_id.clone()),
            "asset_id": ft2_asset_id.clone(),
            "amount": U128(dex_ft2_liquidity),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(user1_ft1),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft1_deposit),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let mut user1_ft1_wallet = user1_ft1 - ft1_deposit;
    let mut user1_ft1_on_engine = ft1_deposit;
    let mut oracle_ft1_fees = 0u128;
    let mut oracle_near_fees = 0u128;

    // user3 takes the fees of the oracle
    let oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        NearToken::from_near(2),
    )
    .await;
    let oracle_fee_receiver = async |oracle_key: &SecretKey| {
        dex_engine_contract
            .view("oracle_fee_receiver")
            .args_json(json!({ "oracle_key": oracle_key_handle(oracle_key) }))
            .await
            .unwrap()
            .json::<Option<AccountId>>()
            .unwrap()
    };
    let oracle_fees = async |oracle_key: &SecretKey| {
        dex_engine_contract
            .view("oracle_fees")
            .args_json(json!({ "oracle_key": oracle_key_handle(oracle_key) }))
            .await
            .unwrap()
            .json::<HashMap<AssetId, U128>>()
            .unwrap()
    };
    assert_eq!(
        oracle_fee_receiver(&oracle_key).await,
        Some(user3.id().clone())
    );
    assert!(oracle_fees(&oracle_key).await.is_empty());

    let oracle_request =
        |oracle_key: &SecretKey, fee_asset: &AssetId, fee: u128| Operation::OracleRequest {
            oracle_key: oracle_key_handle(oracle_key),
            dex_id: dex_id.clone(),
            request: Base64VecU8(request.clone()),
            fee: (fee_asset.clone(), TokenAmount::new(fee)),
            swap: None,
            rescue_address: None,
        };
    let oracle_rate_swap = |asset_in: &AssetId, amount: u128| Operation::SwapSimple {
        dex_id: dex_id.clone(),
        message: Base64VecU8(
            near_sdk::borsh::to_vec(&SwapMessage::OracleRate {
                oracle_key: oracle_key_handle(&oracle_key),
                request: request.clone(),
            })
            .unwrap(),
        ),
        asset_in: asset_in.clone(),
        asset_out: ft2_asset_id.clone(),
        amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(amount))),
        constraint: None,
        quote_improvement_fee: None,
    };
    // What a deposit leaves after the oracle's fee
    let swap_rest_of_deposit = |asset_in: &AssetId| Operation::SwapSimple {
        dex_id: dex_id.clone(),
        message: Base64VecU8(
            near_sdk::borsh::to_vec(&SwapMessage::OracleRate {
                oracle_key: oracle_key_handle(&oracle_key),
                request: request.clone(),
            })
            .unwrap(),
        ),
        asset_in: asset_in.clone(),
        asset_out: ft2_asset_id.clone(),
        amount: SwapOperationAmount::EntireBalanceIn,
        constraint: None,
        quote_improvement_fee: None,
    };
    let withdraw_swap_output = || Operation::Withdraw {
        asset_id: ft2_asset_id.clone(),
        amount: WithdrawAmount::PreviousSwapOutput,
        to: None,
        rescue_address: None,
    };
    let execute_operations = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
            }))
    };
    let deposit_near = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "deposit_near")
            .max_gas()
            .deposit(NearToken::from_yoctonear(near_deposit))
            .args_json(json!({
                "operations": operations,
            }))
    };
    let deposit_ft1 = |amount: u128, operations: Vec<Operation>| {
        user1
            .call(ft1.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(amount),
                "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
            }))
    };
    let respond = async |nonces: Vec<Base64VecU8>| {
        let outcome = oracle_respond(
            &sandbox,
            &dex_engine_contract,
            &oracle_key,
            &request,
            near_sdk::borsh::to_vec(&rate).unwrap(),
            nonces,
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
    };
    let balance_on_engine = async |account: &near_workspaces::Account, asset_id: &AssetId| {
        get_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(account.id().clone()),
            asset_id.clone(),
        )
        .await
        .unwrap()
        .unwrap()
        .0
    };
    let total_in_custody = async |asset_id: &AssetId| {
        dex_engine_contract
            .view("total_in_custody")
            .args_json(json!({ "asset_id": asset_id }))
            .await
            .unwrap()
            .json::<Option<U128>>()
            .unwrap()
            .unwrap()
            .0
    };

    // An oracle takes no requests before it sets its fees
    let result = execute_operations(vec![oracle_request(&oracle_key, &ft1_asset_id, ft1_fee)])
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("doesn't take fees in"),
        "{result:?}"
    );

    // Only the fee receiver sets the fees, in assets that it registered, and its storage balance
    // pays for their storage
    let fees = [(AssetId::Near, near_fee), (ft1_asset_id.clone(), ft1_fee)];
    let result = set_oracle_fees(&dex_engine_contract, &user4, &oracle_key, &fees).await;
    assert!(
        format!("{result:?}").contains("Only the fee receiver of the oracle can set its fees"),
        "{result:?}"
    );
    let result = set_oracle_fees(
        &dex_engine_contract,
        &user3,
        &oracle_key,
        &[(AssetId::Nep141("unregistered.near".parse().unwrap()), 1)],
    )
    .await;
    assert!(
        format!("{result:?}").contains("is not registered for"),
        "{result:?}"
    );
    let storage_usage = || async {
        dex_engine_contract
            .view_account()
            .await
            .unwrap()
            .storage_usage
    };
    let storage_available = async |account: &near_workspaces::Account| {
        get_storage_balance(&dex_engine_contract, account.id())
            .await
            .unwrap()
            .unwrap()
            .available
    };
    let storage_usage_before_fees = storage_usage().await;
    let storage_available_before_fees = storage_available(&user3).await;
    let result = set_oracle_fees(&dex_engine_contract, &user3, &oracle_key, &fees).await;
    assert_success(&result).unwrap();
    assert_eq!(
        oracle_fees(&oracle_key).await,
        HashMap::from([
            (AssetId::Near, U128(near_fee)),
            (ft1_asset_id.clone(), U128(ft1_fee))
        ])
    );
    assert!(storage_usage().await > storage_usage_before_fees);
    assert_eq!(
        storage_available_before_fees.saturating_sub(storage_available(&user3).await),
        near_sdk::env::storage_byte_cost()
            .saturating_mul((storage_usage().await - storage_usage_before_fees) as u128)
    );

    // Requests that take nothing: of an oracle without a fee receiver, with a fee lower or higher
    // than the oracle's, in an asset that the oracle doesn't take fees in, and of deposits of
    // another asset or of less than the fee
    let near_in_custody = total_in_custody(&AssetId::Near).await;
    let ft1_in_custody = total_in_custody(&ft1_asset_id).await;
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let unknown_oracle_key = SecretKey::from_random(KeyType::ED25519);
    for (transaction, error) in [
        (
            execute_operations(vec![oracle_request(
                &unknown_oracle_key,
                &ft1_asset_id,
                ft1_fee,
            )]),
            "has no fee receiver",
        ),
        (
            execute_operations(vec![oracle_request(
                &oracle_key,
                &ft1_asset_id,
                ft1_fee - 1,
            )]),
            "is 3 nep141:",
        ),
        (
            execute_operations(vec![oracle_request(
                &oracle_key,
                &ft1_asset_id,
                ft1_fee + 1,
            )]),
            "is 3 nep141:",
        ),
        (
            execute_operations(vec![oracle_request(&oracle_key, &ft2_asset_id, u128::MAX)]),
            "doesn't take fees in",
        ),
        (
            deposit_near(vec![oracle_request(
                &oracle_key,
                &AssetId::Near,
                near_fee - 1,
            )]),
            "is 1000000000000000000000 near, not 999999999999999999999",
        ),
        (
            deposit_ft1(
                ft1_deposit,
                vec![oracle_request(&oracle_key, &ft1_asset_id, ft1_fee + 1)],
            ),
            ", not 4",
        ),
        (
            deposit_ft1(
                ft1_deposit,
                vec![oracle_request(&oracle_key, &AssetId::Near, near_fee)],
            ),
            "The oracle's fee must be in the deposited asset",
        ),
        (
            deposit_ft1(
                ft1_fee - 1,
                vec![oracle_request(&oracle_key, &ft1_asset_id, ft1_fee)],
            ),
            "is less than the oracle's fee",
        ),
    ] {
        let result = transaction.transact().await.unwrap();
        assert!(format!("{result:?}").contains(error), "{error}: {result:?}");
    }
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_eq!(
        balance_on_engine(&user1, &ft1_asset_id).await,
        user1_ft1_on_engine
    );
    assert!(
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await)
            < max_gas_cost
    );
    assert_eq!(total_in_custody(&AssetId::Near).await, near_in_custody);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // Operations that run pay the fee: from the balance of the account that called
    // execute_operations, and from deposits, which swap what the fee leaves of them
    let waiting_without_deposit = execute_operations(vec![
        oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
        oracle_rate_swap(&ft1_asset_id, swap_amount),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(&oracle_key, &AssetId::Near, near_fee),
        swap_rest_of_deposit(&AssetId::Near),
        withdraw_swap_output(),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(
        ft1_deposit,
        vec![
            oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
            swap_rest_of_deposit(&ft1_asset_id),
            withdraw_swap_output(),
        ],
    )
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(
        &sandbox,
        &[
            &waiting_without_deposit,
            &waiting_near_deposit,
            &waiting_ft_deposit,
        ],
        &request,
    )
    .await;
    // While the operations wait, the fee is neither the trader's nor the oracle's
    assert_eq!(
        balance_on_engine(&user1, &ft1_asset_id).await,
        user1_ft1_on_engine - ft1_fee
    );
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, 0);
    assert_eq!(balance_on_engine(&user3, &AssetId::Near).await, 0);
    assert_eq!(
        total_in_custody(&AssetId::Near).await,
        near_in_custody + near_deposit
    );
    assert_eq!(
        total_in_custody(&ft1_asset_id).await,
        ft1_in_custody + ft1_deposit
    );
    respond(waiting_operations).await;
    let result = waiting_without_deposit.await.unwrap();
    assert_success(&result).unwrap();
    // The deposits say that they used everything
    let result = executed(&sandbox, waiting_near_deposit).await;
    assert_success(&result).unwrap();
    assert!(result.raw_bytes().unwrap().is_empty());
    let result = executed(&sandbox, waiting_ft_deposit).await;
    assert_success(&result).unwrap();
    assert_eq!(result.json::<U128>().unwrap(), U128(ft1_deposit));
    user1_ft1_on_engine -= swap_amount + ft1_fee;
    user1_ft1_wallet -= ft1_deposit;
    oracle_ft1_fees += 2 * ft1_fee;
    oracle_near_fees += near_fee;
    let user1_ft2_wallet = (near_deposit - near_fee + ft1_deposit - ft1_fee) * rate;
    assert_eq!(
        balance_on_engine(&user1, &ft1_asset_id).await,
        user1_ft1_on_engine
    );
    assert_eq!(
        balance_on_engine(&user1, &ft2_asset_id).await,
        swap_amount * rate
    );
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_ft_balance(&user1, ft2.clone(), U128(user1_ft2_wallet))
        .await
        .unwrap();
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
    assert_eq!(
        balance_on_engine(&user3, &AssetId::Near).await,
        oracle_near_fees
    );
    let near_in_custody = near_in_custody + near_deposit;
    let ft1_in_custody = ft1_in_custody + ft1_deposit;
    assert_eq!(total_in_custody(&AssetId::Near).await, near_in_custody);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // The oracle keeps the fee of operations that fail after it responds, and the rest of a
    // deposit is refunded
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_without_deposit = execute_operations(vec![
        oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
        oracle_rate_swap(&ft1_asset_id, user1_ft1_on_engine),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(&oracle_key, &AssetId::Near, near_fee),
        oracle_rate_swap(&AssetId::Near, near_deposit),
        withdraw_swap_output(),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(
        ft1_deposit,
        vec![
            oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
            oracle_rate_swap(&ft1_asset_id, ft1_deposit),
            withdraw_swap_output(),
        ],
    )
    .transact_async()
    .await
    .unwrap();
    let waiting_operations = waiting_for_oracle_request(
        &sandbox,
        &[
            &waiting_without_deposit,
            &waiting_near_deposit,
            &waiting_ft_deposit,
        ],
        &request,
    )
    .await;
    respond(waiting_operations).await;
    // The transaction fails as the operations did
    let result = waiting_without_deposit.await.unwrap();
    assert!(result.is_failure());
    assert!(format!("{result:?}").contains("Insufficient balance"));
    assert!(format!("{result:?}").contains("Operations after the oracle request failed"));
    // The deposits said that they used everything, and refund themselves once the operations fail
    for (waiting, returned) in [
        (waiting_near_deposit, Vec::new()),
        (
            waiting_ft_deposit,
            json!(U128(ft1_deposit)).to_string().into_bytes(),
        ),
    ] {
        let result = executed(&sandbox, waiting).await;
        assert!(format!("{result:?}").contains("Not enough input balance in anonymous assets"));
        let settle_gas = result
            .receipt_outcomes()
            .iter()
            .find(|outcome| {
                outcome
                    .logs
                    .iter()
                    .any(|log| log == "Operations after the oracle request failed")
            })
            .expect("No receipt logged that the operations failed")
            .gas_burnt;
        println!("Paid the oracle and refunded after failed operations with {settle_gas}");
        assert!(settle_gas < GAS_FOR_AFTER_ORACLE_OPERATIONS);
        assert_eq!(result.raw_bytes().unwrap(), returned);
    }
    user1_ft1_on_engine -= ft1_fee;
    user1_ft1_wallet -= ft1_fee;
    oracle_ft1_fees += 2 * ft1_fee;
    oracle_near_fees += near_fee;
    assert_eq!(
        balance_on_engine(&user1, &ft1_asset_id).await,
        user1_ft1_on_engine
    );
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_ft_balance(&user1, ft2.clone(), U128(user1_ft2_wallet))
        .await
        .unwrap();
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
    assert_eq!(
        balance_on_engine(&user3, &AssetId::Near).await,
        oracle_near_fees
    );
    let user1_near_paid =
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await);
    assert!(user1_near_paid >= NearToken::from_yoctonear(near_fee));
    assert!(user1_near_paid < NearToken::from_yoctonear(near_fee).saturating_add(max_gas_cost));
    let near_in_custody = near_in_custody + near_fee;
    let ft1_in_custody = ft1_in_custody + ft1_fee;
    assert_eq!(total_in_custody(&AssetId::Near).await, near_in_custody);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // The fee is refunded with the deposit if the oracle doesn't respond in time
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_without_deposit = execute_operations(vec![
        oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
        oracle_rate_swap(&ft1_asset_id, swap_amount),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_near_deposit = deposit_near(vec![
        oracle_request(&oracle_key, &AssetId::Near, near_fee),
        swap_rest_of_deposit(&AssetId::Near),
        withdraw_swap_output(),
    ])
    .transact_async()
    .await
    .unwrap();
    let waiting_ft_deposit = deposit_ft1(
        ft1_deposit,
        vec![
            oracle_request(&oracle_key, &ft1_asset_id, ft1_fee),
            swap_rest_of_deposit(&ft1_asset_id),
            withdraw_swap_output(),
        ],
    )
    .transact_async()
    .await
    .unwrap();
    waiting_for_oracle_request(
        &sandbox,
        &[
            &waiting_without_deposit,
            &waiting_near_deposit,
            &waiting_ft_deposit,
        ],
        &request,
    )
    .await;
    sandbox.fast_forward(250).await.unwrap();
    let result = waiting_without_deposit.await.unwrap();
    assert!(result.is_failure());
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    for waiting in [waiting_near_deposit, waiting_ft_deposit] {
        let result = executed(&sandbox, waiting).await;
        assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    }
    assert_eq!(
        balance_on_engine(&user1, &ft1_asset_id).await,
        user1_ft1_on_engine
    );
    assert_ft_balance(&user1, ft1.clone(), U128(user1_ft1_wallet))
        .await
        .unwrap();
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
    assert_eq!(
        balance_on_engine(&user3, &AssetId::Near).await,
        oracle_near_fees
    );
    assert!(
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await)
            < max_gas_cost
    );
    assert_eq!(total_in_custody(&AssetId::Near).await, near_in_custody);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);
    wait_for_blocks(&sandbox, 3).await;
    assert_untracked_near(&dex_engine_contract).await.unwrap();

    // A deposit that can't be refunded to a trader without a balance of it on the engine goes to
    // the rescue address of the oracle request, user4's balance
    let trader = sandbox.dev_create_account().await.unwrap();
    ft_storage_deposit(&ft1, &trader).await;
    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": trader.id(),
            "amount": U128(ft1_deposit),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let operations = vec![
        Operation::OracleRequest {
            oracle_key: oracle_key_handle(&oracle_key),
            dex_id: dex_id.clone(),
            request: Base64VecU8(request.clone()),
            fee: (ft1_asset_id.clone(), TokenAmount::new(ft1_fee)),
            swap: None,
            rescue_address: Some(user4.id().clone()),
        },
        swap_rest_of_deposit(&ft1_asset_id),
        withdraw_swap_output(),
    ];
    let waiting = trader
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(ft1_deposit),
            "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
        }))
        .transact_async()
        .await
        .unwrap();
    waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    let result = trader
        .call(ft1.id(), "storage_unregister")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let user4_ft1_on_engine = balance_on_engine(&user4, &ft1_asset_id).await;
    sandbox.fast_forward(250).await.unwrap();
    let result = executed(&sandbox, waiting).await;
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    assert_eq!(
        balance_on_engine(&user4, &ft1_asset_id).await,
        user4_ft1_on_engine + ft1_deposit
    );
    let ft1_in_custody = ft1_in_custody + ft1_deposit;
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // Removing the key removes its fee receiver and fees, whose storage the receiver gets back,
    // and what the oracle took stays the receiver's
    let storage_available_before_key = storage_available(&user3).await;
    let small_oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        NearToken::from_millinear(600),
    )
    .await;
    let storage_available_before_fees = storage_available(&user3).await;
    assert!(storage_available_before_fees < storage_available_before_key);
    let result = set_oracle_fees(&dex_engine_contract, &user3, &small_oracle_key, &fees).await;
    assert_success(&result).unwrap();
    assert!(storage_available(&user3).await < storage_available_before_fees);
    let outcome = call_engine_with_gas_key(
        &sandbox,
        &dex_engine_contract,
        &small_oracle_key,
        "remove_oracle_key",
        json!({
            "receiver_id": user4.id(),
        }),
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    assert_eq!(oracle_fee_receiver(&small_oracle_key).await, None);
    assert!(oracle_fees(&small_oracle_key).await.is_empty());
    assert_eq!(
        storage_available(&user3).await,
        storage_available_before_key
    );
    let result = execute_operations(vec![oracle_request(
        &small_oracle_key,
        &ft1_asset_id,
        ft1_fee,
    )])
    .transact()
    .await
    .unwrap();
    assert!(
        format!("{result:?}").contains("has no fee receiver"),
        "{result:?}"
    );
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
}

#[tokio::test]
async fn test_oracle_fee_swap() {
    let request = b"request paid with a swap".to_vec();
    let pool_creation_near = NearToken::from_near(1).as_yoctonear();
    let mut pool_near = NearToken::from_near(10).as_yoctonear();
    let mut pool_ft1 = 1_000_000_000_000u128;
    let ft1_fee = 1_000_000u128;
    let user1_near_on_engine = NearToken::from_near(5).as_yoctonear();
    let near_deposit = NearToken::from_near(1).as_yoctonear();
    let max_gas_cost = NearToken::from_millinear(100);

    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user3,
        deployer,
        ft1,
        ..
    } = setup_test_environment_on_own_sandbox(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());

    // The dex has a pool of NEAR and ft1, which the swaps buy the oracle's fee in ft1 on, and
    // user1 has NEAR on the engine
    let result = deployer
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(pool_ft1),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(NearToken::from_yoctonear(pool_creation_near + pool_near))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "create_pool".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&CreatePoolArgs {
                            assets: (AssetId::Near, ft1_asset_id.clone()),
                        })
                        .unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([(
                        AssetId::Near,
                        TokenAmount::new(pool_creation_near),
                    )]),
                },
                Operation::DexCall {
                    dex_id: dex_id.clone(),
                    method: "add_liquidity".to_string(),
                    args: Base64VecU8(
                        near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap(),
                    ),
                    attached_assets: HashMap::from_iter([
                        (AssetId::Near, TokenAmount::new(pool_near)),
                        (ft1_asset_id.clone(), TokenAmount::new(pool_ft1)),
                    ]),
                },
            ],
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(NearToken::from_yoctonear(user1_near_on_engine))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let mut user1_near_on_engine = user1_near_on_engine;

    // user3 takes the fees of the oracle, only in ft1
    let oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        NearToken::from_near(2),
    )
    .await;
    let result = set_oracle_fees(
        &dex_engine_contract,
        &user3,
        &oracle_key,
        &[(ft1_asset_id.clone(), ft1_fee)],
    )
    .await;
    assert_success(&result).unwrap();
    let mut oracle_ft1_fees = 0u128;

    let oracle_request_paid_with_swap =
        |asset_in: &AssetId, maximum_in: Option<u128>| Operation::OracleRequest {
            oracle_key: oracle_key_handle(&oracle_key),
            dex_id: dex_id.clone(),
            request: Base64VecU8(request.clone()),
            fee: (ft1_asset_id.clone(), TokenAmount::new(ft1_fee)),
            swap: Some(OracleFeeSwap {
                dex_id: dex_id.clone(),
                message: Base64VecU8(
                    near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id: 0 }).unwrap(),
                ),
                asset_in: asset_in.clone(),
                constraint: maximum_in.map(TokenAmount::new),
            }),
            rescue_address: None,
        };
    let oracle_request_paid_with_near = |maximum_near_in: Option<u128>| {
        oracle_request_paid_with_swap(&AssetId::Near, maximum_near_in)
    };
    let withdraw_rest_of_deposit = Operation::Withdraw {
        asset_id: AssetId::Near,
        amount: WithdrawAmount::Full { at_least: None },
        to: None,
        rescue_address: None,
    };
    // What the pool takes for the fee, as the test dex rounds it
    let mut buy_fee_on_pool = || {
        let near_in = pool_near * ft1_fee / (pool_ft1 - ft1_fee) + 1;
        pool_near += near_in;
        pool_ft1 -= ft1_fee;
        near_in
    };
    let execute_operations = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
            }))
    };
    let deposit_near = |operations: Vec<Operation>| {
        user1
            .call(dex_engine_contract.id(), "deposit_near")
            .max_gas()
            .deposit(NearToken::from_yoctonear(near_deposit))
            .args_json(json!({
                "operations": operations,
            }))
    };
    let respond = async |nonces: Vec<Base64VecU8>| {
        let outcome = oracle_respond(
            &sandbox,
            &dex_engine_contract,
            &oracle_key,
            &request,
            Vec::new(),
            nonces,
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
    };
    let balance_on_engine = async |account: &near_workspaces::Account, asset_id: &AssetId| {
        get_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(account.id().clone()),
            asset_id.clone(),
        )
        .await
        .unwrap()
        .unwrap()
        .0
    };
    let total_in_custody = async |asset_id: &AssetId| {
        dex_engine_contract
            .view("total_in_custody")
            .args_json(json!({ "asset_id": asset_id }))
            .await
            .unwrap()
            .json::<Option<U128>>()
            .unwrap()
            .unwrap()
            .0
    };
    let near_in_custody = total_in_custody(&AssetId::Near).await;
    let ft1_in_custody = total_in_custody(&ft1_asset_id).await;

    // A swap that takes more than its constraint fails the request before the oracle is asked
    let result = execute_operations(vec![oracle_request_paid_with_near(Some(1))])
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("Input amount is greater than constraint"),
        "{result:?}"
    );
    let result = deposit_near(vec![oracle_request_paid_with_swap(&ft1_asset_id, None)])
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("The oracle fee swap must be from another asset"),
        "{result:?}"
    );

    // The swap buys the fee with the balance of the account that called execute_operations, and
    // with a deposit, whose rest the operations after the request withdraw
    let waiting_without_deposit = execute_operations(vec![oracle_request_paid_with_near(None)])
        .transact_async()
        .await
        .unwrap();
    let nonces = waiting_for_oracle_request(&sandbox, &[&waiting_without_deposit], &request).await;
    let near_in_without_deposit = buy_fee_on_pool();
    user1_near_on_engine -= near_in_without_deposit;
    // While the operations wait, the fee is neither the trader's nor the oracle's
    assert_eq!(
        balance_on_engine(&user1, &AssetId::Near).await,
        user1_near_on_engine
    );
    assert_eq!(balance_on_engine(&user1, &ft1_asset_id).await, 0);
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, 0);
    respond(nonces).await;
    let result = waiting_without_deposit.await.unwrap();
    assert_success(&result).unwrap();
    oracle_ft1_fees += ft1_fee;

    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_near_deposit = deposit_near(vec![
        oracle_request_paid_with_near(Some(near_deposit)),
        withdraw_rest_of_deposit.clone(),
    ])
    .transact_async()
    .await
    .unwrap();
    let nonces = waiting_for_oracle_request(&sandbox, &[&waiting_near_deposit], &request).await;
    let near_in_deposit = buy_fee_on_pool();
    respond(nonces).await;
    let result = executed(&sandbox, waiting_near_deposit).await;
    assert_success(&result).unwrap();
    oracle_ft1_fees += ft1_fee;
    let user1_near_paid =
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await);
    assert!(user1_near_paid >= NearToken::from_yoctonear(near_in_deposit));
    assert!(
        user1_near_paid < NearToken::from_yoctonear(near_in_deposit).saturating_add(max_gas_cost)
    );
    assert_eq!(
        balance_on_engine(&user1, &AssetId::Near).await,
        user1_near_on_engine
    );
    assert_eq!(balance_on_engine(&user1, &ft1_asset_id).await, 0);
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
    let near_in_custody = near_in_custody + near_in_deposit;
    assert_eq!(total_in_custody(&AssetId::Near).await, near_in_custody);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // If the oracle doesn't respond in time, the swap stays made and the fee is refunded in the
    // fee asset: to the balance of the account that called execute_operations, and to the wallet
    // of the sender of a deposit, with the rest of the deposit
    let user1_near_before = near_balance_after_refunds(&sandbox, &user1).await;
    let waiting_without_deposit = execute_operations(vec![oracle_request_paid_with_near(None)])
        .transact_async()
        .await
        .unwrap();
    waiting_for_oracle_request(&sandbox, &[&waiting_without_deposit], &request).await;
    let near_in_without_deposit = buy_fee_on_pool();
    user1_near_on_engine -= near_in_without_deposit;
    let waiting_near_deposit = deposit_near(vec![
        oracle_request_paid_with_near(None),
        withdraw_rest_of_deposit,
    ])
    .transact_async()
    .await
    .unwrap();
    waiting_for_oracle_request(&sandbox, &[&waiting_near_deposit], &request).await;
    let near_in_deposit = buy_fee_on_pool();
    sandbox.fast_forward(250).await.unwrap();
    let result = waiting_without_deposit.await.unwrap();
    assert!(result.is_failure());
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    let result = executed(&sandbox, waiting_near_deposit).await;
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    assert_eq!(
        balance_on_engine(&user1, &AssetId::Near).await,
        user1_near_on_engine
    );
    assert_eq!(balance_on_engine(&user1, &ft1_asset_id).await, ft1_fee);
    assert_ft_balance(&user1, ft1.clone(), U128(ft1_fee))
        .await
        .unwrap();
    assert_eq!(
        balance_on_engine(&user3, &ft1_asset_id).await,
        oracle_ft1_fees
    );
    let user1_near_paid =
        user1_near_before.saturating_sub(near_balance_after_refunds(&sandbox, &user1).await);
    assert!(user1_near_paid >= NearToken::from_yoctonear(near_in_deposit));
    assert!(
        user1_near_paid < NearToken::from_yoctonear(near_in_deposit).saturating_add(max_gas_cost)
    );
    assert_eq!(
        total_in_custody(&AssetId::Near).await,
        near_in_custody + near_in_deposit
    );
    assert_eq!(
        total_in_custody(&ft1_asset_id).await,
        ft1_in_custody - ft1_fee
    );
    wait_for_blocks(&sandbox, 3).await;
    assert_untracked_near(&dex_engine_contract).await.unwrap();
}

async fn get_fee_discount_signer(dex_engine_contract: &Contract) -> Option<near_sdk::PublicKey> {
    dex_engine_contract
        .view("get_fee_discount_signer")
        .await
        .unwrap()
        .json()
        .unwrap()
}

#[tokio::test]
async fn test_set_fee_discount_signer() {
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ..
    } = setup_test_environment().await;
    let fee_discount_signer = SecretKey::from_seed(KeyType::ED25519, "fee-discount-signer");
    let other_fee_discount_signer =
        SecretKey::from_seed(KeyType::SECP256K1, "other-fee-discount-signer");
    let public_key = |signer: &SecretKey| -> near_sdk::PublicKey {
        signer.public_key().to_string().parse().unwrap()
    };

    // A new engine has no signer, so fee discounts are disabled
    assert_eq!(get_fee_discount_signer(&dex_engine_contract).await, None);

    // Only the engine's own account sets it, not even the trusted code deployer
    for account in [&user1, &deployer] {
        let result = account
            .call(dex_engine_contract.id(), "set_fee_discount_signer")
            .max_gas()
            .args_json(json!({ "fee_discount_signer": public_key(&fee_discount_signer) }))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await
            .unwrap();
        assert!(
            format!("{result:?}").contains("Method set_fee_discount_signer is private"),
            "{result:#?}"
        );
    }
    assert_eq!(get_fee_discount_signer(&dex_engine_contract).await, None);

    for signer in [&fee_discount_signer, &other_fee_discount_signer] {
        let result = set_fee_discount_signer(&dex_engine_contract, Some(signer)).await;
        assert_success(&result).unwrap();
        assert_eq!(
            get_fee_discount_signer(&dex_engine_contract).await,
            Some(public_key(signer))
        );
    }

    // `None` disables fee discounts again
    let result = set_fee_discount_signer(&dex_engine_contract, None).await;
    assert_success(&result).unwrap();
    assert_eq!(get_fee_discount_signer(&dex_engine_contract).await, None);
}

/// What the engine says the staking contract took in the `protocol_fees_sent` events of the
/// transaction
fn protocol_fees_sent(result: &ExecutionFinalResult) -> Vec<(AccountId, AssetId, u128)> {
    result
        .logs()
        .into_iter()
        .filter_map(|log| log.strip_prefix("EVENT_JSON:"))
        .filter_map(|event| near_sdk::serde_json::from_str(event).ok())
        .filter_map(|event| match event {
            IntearDexEvent::ProtocolFeesSent {
                staking_contract_id,
                asset_id,
                amount,
            } => Some((staking_contract_id, asset_id, amount.get())),
            _ => None,
        })
        .collect()
}

/// A swap of an exact amount of `asset_id` for itself on the test dex, which takes
/// `protocol_fee` of it for the protocol
fn swap_with_protocol_fee(
    dex_id: &DexId,
    asset_id: &AssetId,
    amount: u128,
    protocol_fee: u128,
) -> Operation {
    Operation::SwapSimple {
        dex_id: dex_id.clone(),
        message: Base64VecU8(
            near_sdk::borsh::to_vec(&SwapMessage::SameWithProtocolFee {
                protocol_fee: TokenAmount::new(protocol_fee),
            })
            .unwrap(),
        ),
        asset_in: asset_id.clone(),
        asset_out: asset_id.clone(),
        amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(amount))),
        constraint: None,
        quote_improvement_fee: None,
    }
}

#[tokio::test]
async fn test_protocol_fees() {
    let pool_creation_fee = NearToken::from_millinear(10);
    let pool_liquidity = (1_000_000u128, 2_000_000u128);
    let user1_deposit = 10_000u128;
    let TestContext {
        dex_engine_contract,
        user1,
        user2,
        user3,
        deployer,
        ft1,
        ft2,
        ft3,
        ..
    } = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let staking_token = AssetId::Nep141(ft3.id().clone());
    // user2 stakes ft3, and has storage on it, but no code yet
    let staking_contract = StakingContract {
        account_id: user2.id().clone(),
        token_id: ft3.id().clone(),
    };
    let execute_operations = async |account: &near_workspaces::Account,
                                    operations: Vec<Operation>| {
        account
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({ "operations": operations }))
            .transact()
            .await
            .unwrap()
    };
    let swap_protocol_fees = async |asset_id: &AssetId| {
        user3
            .call(dex_engine_contract.id(), "swap_protocol_fees")
            .max_gas()
            .args_json(json!({ "asset_id": asset_id }))
            .transact()
            .await
            .unwrap()
    };
    let send_protocol_fees = async || {
        user3
            .call(dex_engine_contract.id(), "send_protocol_fees")
            .max_gas()
            .args_json(json!({}))
            .transact()
            .await
            .unwrap()
    };
    let balance_on_engine = async |owner: AccountOrDexId, asset_id: &AssetId| {
        get_inner_asset_balance(&dex_engine_contract, owner, asset_id.clone())
            .await
            .unwrap()
            .map_or(0, |balance| balance.0)
    };
    let total_in_custody = async |asset_id: &AssetId| {
        dex_engine_contract
            .view("total_in_custody")
            .args_json(json!({ "asset_id": asset_id }))
            .await
            .unwrap()
            .json::<Option<U128>>()
            .unwrap()
            .map_or(0, |total| total.0)
    };
    let get_staking_contract = async || {
        dex_engine_contract
            .view("get_staking_contract")
            .await
            .unwrap()
            .json::<Option<StakingContract>>()
            .unwrap()
    };
    let route_on_pool = |pool_id: PoolId| ProtocolFeeRoute {
        oracle_request: None,
        swaps: vec![ProtocolFeeSwap {
            dex_id: dex_id.clone(),
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapMessage::Pool { pool_id }).unwrap()),
            asset_out: staking_token.clone(),
        }],
    };

    // The deployer makes a pool of ft1 and ft3 that the route of ft1 swaps on, and user1 has
    // ft1 and ft2 on the engine
    for (ft, amount) in [(&ft1, pool_liquidity.0), (&ft3, pool_liquidity.1)] {
        let result = deployer
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(amount),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let result = deployer
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(pool_creation_fee)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = execute_operations(
        &deployer,
        vec![
            Operation::DexCall {
                dex_id: dex_id.clone(),
                method: "create_pool".to_string(),
                args: Base64VecU8(
                    near_sdk::borsh::to_vec(&CreatePoolArgs {
                        assets: (ft1_asset_id.clone(), staking_token.clone()),
                    })
                    .unwrap(),
                ),
                attached_assets: HashMap::from([(
                    AssetId::Near,
                    TokenAmount::new(pool_creation_fee.as_yoctonear()),
                )]),
            },
            Operation::DexCall {
                dex_id: dex_id.clone(),
                method: "add_liquidity".to_string(),
                args: Base64VecU8(
                    near_sdk::borsh::to_vec(&AddLiquidityArgs { pool_id: 0 }).unwrap(),
                ),
                attached_assets: HashMap::from([
                    (ft1_asset_id.clone(), TokenAmount::new(pool_liquidity.0)),
                    (staking_token.clone(), TokenAmount::new(pool_liquidity.1)),
                ]),
            },
        ],
    )
    .await;
    assert_success(&result).unwrap();
    for ft in [&ft1, &ft2] {
        let result = deployer
            .call(ft.id(), "ft_transfer")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({ "receiver_id": user1.id(), "amount": U128(user1_deposit) }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
        let result = user1
            .call(ft.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(user1_deposit),
                "msg": "",
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let ft1_in_custody = total_in_custody(&ft1_asset_id).await;
    let dex_ft1 = balance_on_engine(AccountOrDexId::Dex(dex_id.clone()), &ft1_asset_id).await;

    // Without a staking contract, the engine takes no protocol fees, and the dex keeps them
    assert_eq!(get_staking_contract().await, None);
    assert!(
        get_protocol_fee_balances(&dex_engine_contract)
            .await
            .is_empty()
    );
    let result = execute_operations(
        &user1,
        vec![swap_with_protocol_fee(&dex_id, &ft1_asset_id, 1_000, 100)],
    )
    .await;
    assert_success(&result).unwrap();
    assert!(
        get_protocol_fee_balances(&dex_engine_contract)
            .await
            .is_empty()
    );
    assert_eq!(
        balance_on_engine(AccountOrDexId::Dex(dex_id.clone()), &ft1_asset_id).await,
        dex_ft1 + 100
    );
    let result =
        set_protocol_fee_route(&dex_engine_contract, &ft1_asset_id, &route_on_pool(0)).await;
    assert!(format!("{result:?}").contains("No staking contract is set"));

    // Only the engine's own account sets the staking contract, with 1 yoctoNEAR
    let result = user1
        .call(dex_engine_contract.id(), "set_staking_contract")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "staking_contract": staking_contract }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Method set_staking_contract is private"));
    let result = dex_engine_contract
        .as_account()
        .call(dex_engine_contract.id(), "set_staking_contract")
        .max_gas()
        .args_json(json!({ "staking_contract": staking_contract }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("Requires attached deposit of exactly 1 yoctoNEAR"),
        "{result:#?}"
    );
    let result = set_staking_contract(&dex_engine_contract, &staking_contract).await;
    assert_success(&result).unwrap();
    assert_eq!(get_staking_contract().await, Some(staking_contract.clone()));
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await,
        HashMap::from([(staking_token.clone(), 0)])
    );
    // Routes end in the staking token, so it can't change
    let result = set_staking_contract(
        &dex_engine_contract,
        &StakingContract {
            account_id: user2.id().clone(),
            token_id: ft2.id().clone(),
        },
    )
    .await;
    assert!(format!("{result:?}").contains("The staking token can't change"));

    // A route swaps an asset other than the staking token, and ends in the staking token
    let result =
        set_protocol_fee_route(&dex_engine_contract, &staking_token, &route_on_pool(0)).await;
    assert!(
        format!("{result:?}")
            .contains("Protocol fees in the staking token are sent without swapping")
    );
    let result = set_protocol_fee_route(
        &dex_engine_contract,
        &ft1_asset_id,
        &ProtocolFeeRoute {
            oracle_request: None,
            swaps: Vec::new(),
        },
    )
    .await;
    assert!(format!("{result:?}").contains("The route must have at least one swap"));
    let mut route_to_ft2 = route_on_pool(0);
    route_to_ft2.swaps[0].asset_out = ft2_asset_id.clone();
    let result = set_protocol_fee_route(&dex_engine_contract, &ft1_asset_id, &route_to_ft2).await;
    assert!(format!("{result:?}").contains("The route must end in the staking token"));
    let result = user1
        .call(dex_engine_contract.id(), "set_protocol_fee_route")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "asset_id": ft1_asset_id, "route": route_on_pool(0) }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Method set_protocol_fee_route is private"));
    let result = dex_engine_contract
        .as_account()
        .call(dex_engine_contract.id(), "set_protocol_fee_route")
        .max_gas()
        .args_json(json!({ "asset_id": ft1_asset_id, "route": route_on_pool(0) }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}").contains("Requires attached deposit of exactly 1 yoctoNEAR"),
        "{result:#?}"
    );
    let result =
        set_protocol_fee_route(&dex_engine_contract, &ft1_asset_id, &route_on_pool(0)).await;
    assert_success(&result).unwrap();
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await,
        HashMap::from([(staking_token.clone(), 0), (ft1_asset_id.clone(), 0)])
    );

    // Once ft1 has a route, the engine takes half of the dex's protocol fees in it, rounded down,
    // out of the dex's balance, and it still takes none in ft2, which has no route
    let result = execute_operations(
        &user1,
        vec![
            swap_with_protocol_fee(&dex_id, &ft1_asset_id, 1_000, 101),
            swap_with_protocol_fee(&dex_id, &ft2_asset_id, 1_000, 100),
        ],
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await,
        HashMap::from([(staking_token.clone(), 0), (ft1_asset_id.clone(), 50)])
    );
    assert_eq!(
        balance_on_engine(AccountOrDexId::Dex(dex_id.clone()), &ft1_asset_id).await,
        dex_ft1 + 100 + 51
    );
    assert_eq!(
        balance_on_engine(AccountOrDexId::Account(user1.id().clone()), &ft1_asset_id).await,
        user1_deposit - 100 - 101
    );
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);

    // Anyone swaps the protocol fees in an asset with a route for the staking token, which stays
    // in the protocol fees
    let result = swap_protocol_fees(&ft2_asset_id).await;
    assert!(format!("{result:?}").contains("have no route"));
    let result = swap_protocol_fees(&ft1_asset_id).await;
    assert_success(&result).unwrap();
    let staking_tokens_bought = 50 * pool_liquidity.1 / (pool_liquidity.0 + 50);
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await,
        HashMap::from([
            (staking_token.clone(), staking_tokens_bought),
            (ft1_asset_id.clone(), 0)
        ])
    );
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);
    let result = swap_protocol_fees(&ft1_asset_id).await;
    assert!(format!("{result:?}").contains("No protocol fees in"));

    // The staking contract can't take the protocol fees before it has code, so they stay
    let staking_token_in_custody = total_in_custody(&staking_token).await;
    let result = send_protocol_fees().await;
    assert_success(&result).unwrap();
    assert!(protocol_fees_sent(&result).is_empty());
    assert!(format!("{result:?}").contains("The staking contract didn't take"));
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await[&staking_token],
        staking_tokens_bought
    );
    assert_eq!(
        total_in_custody(&staking_token).await,
        staking_token_in_custody
    );
    assert_ft_balance(&user2, ft3.clone(), U128(0))
        .await
        .unwrap();

    // Once it's the staking contract of mainnet, it takes them as revenue of what's locked in it,
    // and they're out of the engine's custody
    let result = user2
        .deploy(&mainnet_code("stakeyourtears.intear.near").await)
        .await
        .unwrap();
    assert!(result.is_success());
    let result = user2
        .call(user2.id(), "new")
        .args_json(json!({ "token_id": ft3.id() }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = send_protocol_fees().await;
    assert_success(&result).unwrap();
    assert_eq!(
        protocol_fees_sent(&result),
        vec![(
            user2.id().clone(),
            staking_token.clone(),
            staking_tokens_bought
        )]
    );
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await[&staking_token],
        0
    );
    assert_eq!(
        total_in_custody(&staking_token).await,
        staking_token_in_custody - staking_tokens_bought
    );
    assert_ft_balance(&user2, ft3.clone(), U128(staking_tokens_bought))
        .await
        .unwrap();
    assert_eq!(
        user2
            .view(user2.id(), "get_total_locked")
            .await
            .unwrap()
            .json::<U128>()
            .unwrap(),
        U128(staking_tokens_bought)
    );
    let result = send_protocol_fees().await;
    assert!(format!("{result:?}").contains("No protocol fees to send"));
}

#[tokio::test]
async fn test_protocol_fee_swap_after_oracle_request() {
    let oracle_fee = 10u128;
    let rate = 2u128;
    let dex_staking_token_liquidity = 1_000_000u128;
    let user1_deposit = 10_000u128;
    let request = b"rate of ft1 in ft3".to_vec();
    let TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user2,
        user3,
        deployer,
        ft1,
        ft2,
        ft3,
        ..
    } = setup_test_environment_on_own_sandbox(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "dex".to_string(),
            code: get_compiled_wasms().await.test_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: deployer.id().clone(),
        id: "dex".to_string(),
    };
    let ft1_asset_id = AssetId::Nep141(ft1.id().clone());
    let ft2_asset_id = AssetId::Nep141(ft2.id().clone());
    let staking_token = AssetId::Nep141(ft3.id().clone());
    let balance_on_engine = async |account: &near_workspaces::Account, asset_id: &AssetId| {
        get_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(account.id().clone()),
            asset_id.clone(),
        )
        .await
        .unwrap()
        .map_or(0, |balance| balance.0)
    };
    let total_in_custody = async |asset_id: &AssetId| {
        dex_engine_contract
            .view("total_in_custody")
            .args_json(json!({ "asset_id": asset_id }))
            .await
            .unwrap()
            .json::<Option<U128>>()
            .unwrap()
            .map_or(0, |total| total.0)
    };

    // The dex pays swaps at the oracle's rate with ft3, and user1 has ft1 on the engine
    let result = deployer
        .call(ft3.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(dex_staking_token_liquidity),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(dex_engine_contract.id(), "transfer_asset")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "to": AccountOrDexId::Dex(dex_id.clone()),
            "asset_id": staking_token,
            "amount": U128(dex_staking_token_liquidity),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "receiver_id": user1.id(), "amount": U128(user1_deposit) }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = user1
        .call(ft1.id(), "ft_transfer_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": dex_engine_contract.id(),
            "amount": U128(user1_deposit),
            "msg": "",
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();

    // user3 takes the fees of the oracle, which it takes only in ft1
    let oracle_key = create_oracle_key(
        &dex_engine_contract,
        &user3,
        KeyType::ED25519,
        NearToken::from_near(2),
    )
    .await;
    let result = set_oracle_fees(
        &dex_engine_contract,
        &user3,
        &oracle_key,
        &[(ft1_asset_id.clone(), oracle_fee)],
    )
    .await;
    assert_success(&result).unwrap();
    let route_after_request = |request: Vec<u8>| ProtocolFeeRoute {
        oracle_request: Some(ProtocolFeeOracleRequest {
            oracle_key: oracle_key_handle(&oracle_key),
            dex_id: dex_id.clone(),
            request: Base64VecU8(request.clone()),
        }),
        swaps: vec![ProtocolFeeSwap {
            dex_id: dex_id.clone(),
            message: Base64VecU8(
                near_sdk::borsh::to_vec(&SwapMessage::OracleRate {
                    oracle_key: oracle_key_handle(&oracle_key),
                    request,
                })
                .unwrap(),
            ),
            asset_out: staking_token.clone(),
        }],
    };
    let result = set_staking_contract(
        &dex_engine_contract,
        &StakingContract {
            account_id: user2.id().clone(),
            token_id: ft3.id().clone(),
        },
    )
    .await;
    assert_success(&result).unwrap();

    // The oracle's fee is paid in the asset that the route swaps, so the oracle takes fees in
    // it, and its request is no longer than operations can make
    let result = set_protocol_fee_route(
        &dex_engine_contract,
        &ft2_asset_id,
        &route_after_request(request.clone()),
    )
    .await;
    assert!(format!("{result:?}").contains("doesn't take fees in"));
    let result = set_protocol_fee_route(
        &dex_engine_contract,
        &ft1_asset_id,
        &route_after_request(vec![0; MAX_ORACLE_REQUEST_BYTES + 1]),
    )
    .await;
    assert!(format!("{result:?}").contains("Request is more than"));
    let result = set_protocol_fee_route(
        &dex_engine_contract,
        &ft1_asset_id,
        &route_after_request(request.clone()),
    )
    .await;
    assert_success(&result).unwrap();

    // The engine takes 100 ft1 of protocol fees, which after the oracle's fee aren't more than 10
    // times it, so they aren't swapped
    let collect_protocol_fees = async || {
        let result = user1
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [swap_with_protocol_fee(&dex_id, &ft1_asset_id, 1_000, 200)],
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    };
    let start_swap = async || {
        user1
            .call(dex_engine_contract.id(), "swap_protocol_fees")
            .max_gas()
            .args_json(json!({ "asset_id": ft1_asset_id }))
            .transact_async()
            .await
            .unwrap()
    };
    let protocol_fees_in =
        async |asset_id: &AssetId| get_protocol_fee_balances(&dex_engine_contract).await[asset_id];
    collect_protocol_fees().await;
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 100);
    let result = user1
        .call(dex_engine_contract.id(), "swap_protocol_fees")
        .max_gas()
        .args_json(json!({ "asset_id": ft1_asset_id }))
        .transact()
        .await
        .unwrap();
    assert!(
        format!("{result:?}")
            .contains("Swap amount should be at least 10x higher than the oracle fee")
    );
    collect_protocol_fees().await;
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 200);
    let ft1_in_custody = total_in_custody(&ft1_asset_id).await;

    // While the swap waits for the oracle, the protocol fees and the oracle's fee are taken out,
    // and if it doesn't respond in time, they go back
    let waiting = start_swap().await;
    waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 0);
    sandbox.fast_forward(250).await.unwrap();
    let result = waiting.await.unwrap();
    assert_success(&result).unwrap();
    assert!(format!("{result:?}").contains("Oracle didn't respond in time"));
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 200);
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, 0);

    // If the swaps fail with the oracle's response, the protocol fees don't pay it, and everything
    // goes back, so that swaps that fail can't spend them on the oracle again and again
    let waiting = start_swap().await;
    let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    let outcome = oracle_respond(
        &sandbox,
        &dex_engine_contract,
        &oracle_key,
        &request,
        b"not a rate".to_vec(),
        nonces,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = waiting.await.unwrap();
    assert_success(&result).unwrap();
    assert!(
        format!("{result:?}").contains("Swapping protocol fees after the oracle request failed")
    );
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 200);
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, 0);

    // Anyone who starts them with too little gas left for them fails at once, since their gas is
    // reserved when they start, so that the oracle doesn't respond to swaps that can't run
    let gas_for_little_more_than_the_callback_after_swaps =
        GAS_FOR_AFTER_ORACLE_OPERATIONS.saturating_add(Gas::from_tgas(7));
    let result = user1
        .call(dex_engine_contract.id(), "swap_protocol_fees")
        .gas(gas_for_little_more_than_the_callback_after_swaps)
        .args_json(json!({ "asset_id": ft1_asset_id }))
        .transact()
        .await
        .unwrap();
    assert!(!result.is_success());
    assert!(format!("{result:?}").contains("Exceeded the prepaid gas"));
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 200);
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, 0);

    // And if they run, the oracle takes its fee, and the rest is swapped at its rate
    let waiting = start_swap().await;
    let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &request).await;
    let outcome = oracle_respond(
        &sandbox,
        &dex_engine_contract,
        &oracle_key,
        &request,
        near_sdk::borsh::to_vec(&rate).unwrap(),
        nonces,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = waiting.await.unwrap();
    assert_success(&result).unwrap();
    let swapped = 200 - oracle_fee;
    assert_eq!(protocol_fees_in(&ft1_asset_id).await, 0);
    assert_eq!(protocol_fees_in(&staking_token).await, swapped * rate);
    assert_eq!(balance_on_engine(&user3, &ft1_asset_id).await, oracle_fee);
    assert_eq!(total_in_custody(&ft1_asset_id).await, ft1_in_custody);
}

/// The borsh of what a view of `dex_id` returns
async fn dex_view_bytes(
    dex_engine_contract: &Contract,
    dex_id: &DexId,
    method: &str,
    args: Vec<u8>,
) -> Vec<u8> {
    dex_engine_contract
        .view("dex_view")
        .args_json(json!({
            "dex_id": dex_id,
            "method": method,
            "args": Base64VecU8(args),
        }))
        .await
        .unwrap()
        .json::<Base64VecU8>()
        .unwrap()
        .0
}

/// The borsh of every pool of an xyk or amp dex, which both view by pool ID
async fn pool_views(dex_engine_contract: &Contract, dex_id: &DexId) -> Vec<Vec<u8>> {
    let pool_count: u32 = near_sdk::borsh::from_slice(
        &dex_view_bytes(dex_engine_contract, dex_id, "get_pool_count", vec![]).await,
    )
    .unwrap();
    assert!(pool_count > 0, "{dex_id} has no pools");
    let mut pools = Vec::new();
    for pool_id in 0..pool_count {
        pools.push(
            dex_view_bytes(
                dex_engine_contract,
                dex_id,
                "get_pool",
                near_sdk::borsh::to_vec(&pool_id).unwrap(),
            )
            .await,
        );
    }
    pools
}

/// The pools of xyk `views`, without the fees of a swap at the time of the view, which fee
/// schedules change
fn xyk_pools(views: &[Vec<u8>]) -> Vec<Option<xyk_dex_types::PoolView>> {
    views
        .iter()
        .map(|view| {
            let mut pool: Option<xyk_dex_types::PoolView> =
                near_sdk::borsh::from_slice(view).unwrap();
            if let Some(
                xyk_dex_types::PoolView::Private { fees, .. }
                | xyk_dex_types::PoolView::Public { fees, .. }
                | xyk_dex_types::PoolView::Launch { fees, .. },
            ) = &mut pool
            {
                fees.receivers.clear();
            }
            pool
        })
        .collect()
}

fn amp_pools(views: &[Vec<u8>]) -> Vec<Option<amp_dex_types::PoolView>> {
    views
        .iter()
        .map(|view| near_sdk::borsh::from_slice(view).unwrap())
        .collect()
}

fn assert_same_pools<Pool: PartialEq + std::fmt::Debug>(pools: Vec<Pool>, expected: Vec<Pool>) {
    assert_eq!(pools.len(), expected.len());
    for (pool_id, (pool, expected)) in pools.iter().zip(&expected).enumerate() {
        assert_eq!(pool, expected, "Pool {pool_id}");
    }
}

#[tokio::test]
async fn test_protocol_fee_migration_of_mainnet_state() {
    let sandbox = near_workspaces::sandbox().await.unwrap();
    let [
        dex_engine_contract,
        staking_token_contract,
        staking_contract,
    ] = import_mainnet_contracts(
        &sandbox,
        [
            "dex.intear.near",
            "token.intear.near",
            "stakeyourtears.intear.near",
        ],
    )
    .await;
    // The owner of the dexes, which is the trusted code deployer of the engine
    let owner = mainnet_account(&sandbox, &"slimedragon.near".parse().unwrap()).await;
    let xyk_dex_id = DexId {
        deployer: owner.id().clone(),
        id: "xyk".to_string(),
    };
    let amp_dex_id = DexId {
        deployer: owner.id().clone(),
        id: "amp".to_string(),
    };
    let staking_token = AssetId::Nep141(staking_token_contract.id().clone());
    let usdc_asset_id: AssetId =
        "nep141:17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1"
            .parse()
            .unwrap();
    let usdt_asset_id: AssetId = "nep141:usdt.tether-token.near".parse().unwrap();
    // The xyk pool of NEAR and the staking token, the amp pool of NEAR and USDC that an oracle
    // rates, and the amp pool of USDt and USDC with a fixed price
    let near_staking_token_pool_id = xyk_dex_types::PoolId::new(274);
    let near_usdc_pool_id = amp_dex_types::PoolId::new(0);
    let usdt_usdc_pool_id = amp_dex_types::PoolId::new(1);
    let fee_discount_signer_before_migration = get_fee_discount_signer(&dex_engine_contract).await;
    let xyk_pools_before_migration = pool_views(&dex_engine_contract, &xyk_dex_id).await;
    let amp_pools_before_migration = pool_views(&dex_engine_contract, &amp_dex_id).await;
    let total_storage_balances = async || {
        near_sdk::serde_json::to_value(
            get_total_storage_balances(&dex_engine_contract)
                .await
                .unwrap(),
        )
        .unwrap()
    };
    let total_in_custody = async |asset_id: &AssetId| {
        dex_engine_contract
            .view("total_in_custody")
            .args_json(json!({ "asset_id": asset_id }))
            .await
            .unwrap()
            .json::<Option<U128>>()
            .unwrap()
            .unwrap()
            .0
    };
    let near_usdc_pool = async || {
        near_sdk::borsh::from_slice::<Option<amp_dex_types::PoolView>>(
            &dex_view_bytes(
                &dex_engine_contract,
                &amp_dex_id,
                "get_pool",
                near_sdk::borsh::to_vec(&near_usdc_pool_id).unwrap(),
            )
            .await,
        )
        .unwrap()
        .unwrap()
    };

    // A trader with NEAR on the engine
    let trader = sandbox.dev_create_account().await.unwrap();
    for (method, args, deposit) in [
        ("storage_deposit", json!({}), NearToken::from_near(1)),
        (
            "register_assets",
            json!({ "asset_ids": [AssetId::Near, staking_token, usdc_asset_id, usdt_asset_id] }),
            NearToken::from_yoctonear(1),
        ),
        ("deposit_near", json!({}), NearToken::from_near(80)),
    ] {
        let result = trader
            .call(dex_engine_contract.id(), method)
            .max_gas()
            .deposit(deposit)
            .args_json(args)
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let near_for_staking_token_message = Base64VecU8(
        near_sdk::borsh::to_vec(&xyk_dex_types::SwapArgs::single_pool(
            near_staking_token_pool_id,
        ))
        .unwrap(),
    );
    let near_in =
        SwapRequestAmount::ExactIn(TokenAmount::new(NearToken::from_near(20).as_yoctonear()));
    let simulate_swap_for_staking_token = async || {
        dex_engine_contract
            .view("simulate_swap_simple")
            .args_json(json!({
                "dex_id": xyk_dex_id,
                "message": near_for_staking_token_message,
                "trader": trader.id(),
                "asset_in": AssetId::Near,
                "asset_out": staking_token,
                "amount": near_in,
            }))
            .await
            .unwrap()
            .json::<(U128, U128)>()
            .unwrap()
            .1
            .0
    };
    let trader_balance = async |asset_id: &AssetId| {
        get_inner_asset_balance(
            &dex_engine_contract,
            AccountOrDexId::Account(trader.id().clone()),
            asset_id.clone(),
        )
        .await
        .unwrap()
        .unwrap()
        .0
    };
    let swap_for_staking_token = async || {
        let balance_before = trader_balance(&staking_token).await;
        let result = trader
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": [Operation::SwapSimple {
                    dex_id: xyk_dex_id.clone(),
                    message: near_for_staking_token_message.clone(),
                    asset_in: AssetId::Near,
                    asset_out: staking_token.clone(),
                    amount: SwapOperationAmount::Amount(near_in),
                    constraint: None,
                    quote_improvement_fee: None,
                }],
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
        trader_balance(&staking_token).await - balance_before
    };

    let total_storage_balances_before_migration = total_storage_balances().await;

    // The engine of this checkout, as `engine upgrade deploy` deploys it: the old code stores the
    // chunks, and migrate runs on the new code in the receipt that deploys it
    let result = deploy_code_in_chunks(
        &dex_engine_contract,
        &get_compiled_wasms().await.contract_wasm,
        700_000,
        "migrate",
        b"{}",
    )
    .await;
    assert_success(&result).unwrap();
    create_translator(&dex_engine_contract).await;
    // The engine reads the state that it had, and the dexes still read theirs
    assert_eq!(
        get_fee_discount_signer(&dex_engine_contract).await,
        fee_discount_signer_before_migration
    );
    assert_eq!(
        dex_engine_contract
            .view("get_trusted_code_deployer")
            .await
            .unwrap()
            .json::<AccountId>()
            .unwrap(),
        *owner.id()
    );
    assert!(!is_paused(&dex_engine_contract).await.unwrap());
    assert_eq!(
        total_storage_balances().await,
        total_storage_balances_before_migration
    );
    assert_same_pools(
        xyk_pools(&pool_views(&dex_engine_contract, &xyk_dex_id).await),
        xyk_pools(&xyk_pools_before_migration),
    );
    assert_same_pools(
        amp_pools(&pool_views(&dex_engine_contract, &amp_dex_id).await),
        amp_pools(&amp_pools_before_migration),
    );
    // It takes no protocol fees until it has a staking contract
    assert_eq!(
        dex_engine_contract
            .view("get_staking_contract")
            .await
            .unwrap()
            .json::<Option<StakingContract>>()
            .unwrap(),
        None
    );
    assert!(
        get_protocol_fee_balances(&dex_engine_contract)
            .await
            .is_empty()
    );
    // The code of the dexes on mainnet, which returns no protocol fees, still swaps
    let expected_out = simulate_swap_for_staking_token().await;
    assert_eq!(swap_for_staking_token().await, expected_out);
    assert!(
        get_protocol_fee_balances(&dex_engine_contract)
            .await
            .is_empty()
    );
    let xyk_pools_before_deploy = pool_views(&dex_engine_contract, &xyk_dex_id).await;
    let amp_pools_before_deploy = pool_views(&dex_engine_contract, &amp_dex_id).await;

    // What `xyk deploy` and `amp deploy` send: a top-up of the dex's storage balance for the codes,
    // and the code with its swap code
    let wasms = get_compiled_wasms().await;
    for (dex_id, code, swap_code) in [
        (&xyk_dex_id, &wasms.xyk_dex_wasm, &wasms.xyk_dex_swap_wasm),
        (&amp_dex_id, &wasms.amp_dex_wasm, &wasms.amp_dex_swap_wasm),
    ] {
        let result = owner
            .batch(dex_engine_contract.id())
            .call(
                Function::new("dex_storage_deposit")
                    .args_json(json!({ "dex_id": dex_id }))
                    .deposit(NearToken::from_near(5))
                    .gas(Gas::from_tgas(10)),
            )
            .call(
                Function::new("deploy_dex_code")
                    .args_json(json!({
                        "last_part_of_id": dex_id.id,
                        "code_base64": BASE64_STANDARD.encode(code),
                        "swap_code_base64": BASE64_STANDARD.encode(swap_code),
                    }))
                    .deposit(NearToken::from_yoctonear(1))
                    .gas(Gas::from_tgas(980)),
            )
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    assert_same_pools(
        xyk_pools(&pool_views(&dex_engine_contract, &xyk_dex_id).await),
        xyk_pools(&xyk_pools_before_deploy),
    );
    assert_same_pools(
        amp_pools(&pool_views(&dex_engine_contract, &amp_dex_id).await),
        amp_pools(&amp_pools_before_deploy),
    );

    // The setup after the upgrade: protocol fees go to the staking contract, NEAR is swapped for
    // the staking token on the xyk pool, and USDC and USDt for NEAR on the amp pools first, after
    // asking the oracle of the NEAR and USDC pool for its prices
    let result = set_staking_contract(
        &dex_engine_contract,
        &StakingContract {
            account_id: staking_contract.id().clone(),
            token_id: staking_token_contract.id().clone(),
        },
    )
    .await;
    assert_success(&result).unwrap();
    let near_for_staking_token = ProtocolFeeSwap {
        dex_id: xyk_dex_id.clone(),
        message: near_for_staking_token_message.clone(),
        asset_out: staking_token.clone(),
    };
    let route_through_amp_pools =
        |oracle_key: &near_sdk::PublicKeyHandle, pool_ids: Vec<amp_dex_types::PoolId>| {
            ProtocolFeeRoute {
                oracle_request: Some(ProtocolFeeOracleRequest {
                    oracle_key: oracle_key.clone(),
                    dex_id: amp_dex_id.clone(),
                    request: Base64VecU8(
                        near_sdk::borsh::to_vec(&amp_dex_types::PricesRequest::of_pools([(
                            &AssetId::Near,
                            &usdc_asset_id,
                        )]))
                        .unwrap(),
                    ),
                }),
                swaps: vec![
                    ProtocolFeeSwap {
                        dex_id: amp_dex_id.clone(),
                        message: Base64VecU8(
                            near_sdk::borsh::to_vec(&amp_dex_types::SwapArgs {
                                routes: vec![amp_dex_types::SwapRoute {
                                    fraction: amp_dex_types::FULL_ROUTE_FRACTION,
                                    pool_ids,
                                }],
                            })
                            .unwrap(),
                        ),
                        asset_out: AssetId::Near,
                    },
                    near_for_staking_token.clone(),
                ],
            }
        };
    let set_routes_through_amp_pools = async |oracle_key: &near_sdk::PublicKeyHandle| {
        for (asset_id, pool_ids) in [
            (&usdc_asset_id, vec![near_usdc_pool_id]),
            (&usdt_asset_id, vec![usdt_usdc_pool_id, near_usdc_pool_id]),
        ] {
            let result = set_protocol_fee_route(
                &dex_engine_contract,
                asset_id,
                &route_through_amp_pools(oracle_key, pool_ids),
            )
            .await;
            assert_success(&result).unwrap();
        }
    };
    let result = set_protocol_fee_route(
        &dex_engine_contract,
        &AssetId::Near,
        &ProtocolFeeRoute {
            oracle_request: None,
            swaps: vec![near_for_staking_token.clone()],
        },
    )
    .await;
    assert_success(&result).unwrap();
    let amp_dex_types::PoolRateSource::Oracle {
        key: mainnet_oracle_key,
        ..
    } = near_usdc_pool().await.rate_source
    else {
        panic!("Pool {near_usdc_pool_id} of {amp_dex_id} has no oracle");
    };
    set_routes_through_amp_pools(&mainnet_oracle_key).await;
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await,
        HashMap::from([
            (AssetId::Near, 0),
            (usdc_asset_id.clone(), 0),
            (usdt_asset_id.clone(), 0),
            (staking_token.clone(), 0),
        ])
    );

    // Swaps take protocol fees in NEAR, which are swapped for the staking token on the xyk pool
    let expected_out = simulate_swap_for_staking_token().await;
    assert_eq!(swap_for_staking_token().await, expected_out);
    assert!(get_protocol_fee_balances(&dex_engine_contract).await[&AssetId::Near] > 0);
    let result = trader
        .call(dex_engine_contract.id(), "swap_protocol_fees")
        .max_gas()
        .args_json(json!({ "asset_id": AssetId::Near }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let staking_tokens_of_near =
        get_protocol_fee_balances(&dex_engine_contract).await[&staking_token];
    assert!(staking_tokens_of_near > 0);

    // The sandbox has no key of the mainnet oracle, so one of the test's rates the NEAR and USDC
    // pool, and responds to the requests of the routes of USDC and USDt instead
    let oracle_key = create_oracle_key(
        &dex_engine_contract,
        &owner,
        KeyType::ED25519,
        NearToken::from_near(2),
    )
    .await;
    let result = owner
        .call(dex_engine_contract.id(), "storage_deposit")
        .max_gas()
        .deposit(NearToken::from_near(1))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = owner
        .call(dex_engine_contract.id(), "register_assets")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "asset_ids": [AssetId::Near, usdc_asset_id, usdt_asset_id] }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = set_oracle_fees(
        &dex_engine_contract,
        &owner,
        &oracle_key,
        &[
            (AssetId::Near, 0),
            (usdc_asset_id.clone(), 0),
            (usdt_asset_id.clone(), 0),
        ],
    )
    .await;
    assert_success(&result).unwrap();
    let result = owner
        .call(dex_engine_contract.id(), "dex_call")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "dex_id": amp_dex_id,
            "method": "set_oracle_key",
            "args": Base64VecU8(
                near_sdk::borsh::to_vec(&amp_dex_types::SetOracleKeyArgs {
                    pool_id: near_usdc_pool_id,
                    oracle_key: oracle_key_handle(&oracle_key),
                })
                .unwrap()
            ),
            "attached_assets": {},
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    set_routes_through_amp_pools(&oracle_key_handle(&oracle_key)).await;
    // The oracle responds with the pool's last price of NEAR in USDC
    let amp_dex_types::PoolRateSource::Oracle { last_price, .. } =
        near_usdc_pool().await.rate_source
    else {
        panic!("Pool {near_usdc_pool_id} of {amp_dex_id} has no oracle");
    };
    let prices = amp_dex_types::PricesResponse {
        exchanges: ["binance", "kraken", "okx"]
            .map(|exchange| amp_dex_types::ExchangePrices {
                exchange: exchange.to_string(),
                prices: vec![last_price, "1".parse().unwrap()],
            })
            .to_vec(),
    };
    let prices_request = near_sdk::borsh::to_vec(&amp_dex_types::PricesRequest::of_pools([(
        &AssetId::Near,
        &usdc_asset_id,
    )]))
    .unwrap();
    let respond_with_prices = async |waiting: TransactionStatus| {
        let nonces = waiting_for_oracle_request(&sandbox, &[&waiting], &prices_request).await;
        let outcome = oracle_respond(
            &sandbox,
            &dex_engine_contract,
            &oracle_key,
            &prices_request,
            near_sdk::borsh::to_vec(&prices).unwrap(),
            nonces,
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
        waiting.await.unwrap()
    };

    // The trader swaps NEAR for USDt on both amp pools, and some of it back for USDC, which
    // takes protocol fees in USDC and USDt
    let usdt_back = 10u128.pow(6);
    let waiting = trader
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [
                Operation::OracleRequest {
                    oracle_key: oracle_key_handle(&oracle_key),
                    dex_id: amp_dex_id.clone(),
                    request: Base64VecU8(prices_request.clone()),
                    fee: (AssetId::Near, TokenAmount::new(0)),
                    swap: None,
                    rescue_address: None,
                },
                Operation::SwapSimple {
                    dex_id: amp_dex_id.clone(),
                    message: Base64VecU8(
                        near_sdk::borsh::to_vec(&amp_dex_types::SwapArgs {
                            routes: vec![amp_dex_types::SwapRoute {
                                fraction: amp_dex_types::FULL_ROUTE_FRACTION,
                                pool_ids: vec![near_usdc_pool_id, usdt_usdc_pool_id],
                            }],
                        })
                        .unwrap(),
                    ),
                    asset_in: AssetId::Near,
                    asset_out: usdt_asset_id.clone(),
                    amount: SwapOperationAmount::Amount(near_in),
                    constraint: None,
                    quote_improvement_fee: None,
                },
                Operation::SwapSimple {
                    dex_id: amp_dex_id.clone(),
                    message: Base64VecU8(
                        near_sdk::borsh::to_vec(&amp_dex_types::SwapArgs::single_pool(
                            usdt_usdc_pool_id,
                        ))
                        .unwrap(),
                    ),
                    asset_in: usdt_asset_id.clone(),
                    asset_out: usdc_asset_id.clone(),
                    amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(
                        TokenAmount::new(usdt_back),
                    )),
                    constraint: None,
                    quote_improvement_fee: None,
                },
            ],
        }))
        .transact_async()
        .await
        .unwrap();
    let result = respond_with_prices(waiting).await;
    assert_success(&result).unwrap();
    let balances = get_protocol_fee_balances(&dex_engine_contract).await;
    assert!(balances[&usdc_asset_id] > 0 && balances[&usdt_asset_id] > 0);

    // The protocol fees in USDt and USDC are swapped for the staking token once the oracle
    // responds to the routes' requests, even if the call that starts their two swaps leaves them
    // only the gas that the engine reserves for them
    let gas_for_the_call_and_what_it_reserves = Gas::from_tgas(7)
        .saturating_add(GAS_FOR_PROTOCOL_FEE_SWAP.saturating_mul(2))
        .saturating_add(GAS_FOR_AFTER_ORACLE_OPERATIONS);
    for asset_id in [&usdt_asset_id, &usdc_asset_id] {
        let staking_tokens_before =
            get_protocol_fee_balances(&dex_engine_contract).await[&staking_token];
        let waiting = trader
            .call(dex_engine_contract.id(), "swap_protocol_fees")
            .gas(gas_for_the_call_and_what_it_reserves)
            .args_json(json!({ "asset_id": asset_id }))
            .transact_async()
            .await
            .unwrap();
        let result = respond_with_prices(waiting).await;
        assert_success(&result).unwrap();
        assert!(
            get_protocol_fee_balances(&dex_engine_contract).await[&staking_token]
                > staking_tokens_before
        );
    }

    // The staking contract takes the staking token as revenue of what's locked in it
    let staking_tokens = get_protocol_fee_balances(&dex_engine_contract).await[&staking_token];
    let total_locked = async || {
        staking_contract
            .view("get_total_locked")
            .await
            .unwrap()
            .json::<U128>()
            .unwrap()
            .0
    };
    let staking_contract_tokens = async || {
        staking_token_contract
            .view("ft_balance_of")
            .args_json(json!({ "account_id": staking_contract.id() }))
            .await
            .unwrap()
            .json::<U128>()
            .unwrap()
            .0
    };
    let total_locked_before = total_locked().await;
    let staking_contract_tokens_before = staking_contract_tokens().await;
    let staking_token_in_custody = total_in_custody(&staking_token).await;
    let result = trader
        .call(dex_engine_contract.id(), "send_protocol_fees")
        .max_gas()
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    assert_eq!(
        protocol_fees_sent(&result),
        vec![(
            staking_contract.id().clone(),
            staking_token.clone(),
            staking_tokens
        )]
    );
    assert_eq!(total_locked().await, total_locked_before + staking_tokens);
    assert_eq!(
        staking_contract_tokens().await,
        staking_contract_tokens_before + staking_tokens
    );
    assert_eq!(
        total_in_custody(&staking_token).await,
        staking_token_in_custody - staking_tokens
    );
    assert_eq!(
        get_protocol_fee_balances(&dex_engine_contract).await[&staking_token],
        0
    );
}
