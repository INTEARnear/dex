#![allow(unused)]

use intear_dex::storage_management::TotalStorageBalances;
use intear_dex_common::{AssetId, DexId, TokenAmount};
use intear_dex_types::{
    AccountOrDexId, FeeDiscount, FeeDiscountSignaturePayload, IntearDexEvent, Operation,
    OracleResponseSignaturePayload, ProtocolFeeRoute, SignedFeeDiscount, StakingContract,
};
use near_contract_standards::storage_management::StorageBalance;
use near_crypto::{KeyType, SecretKey, Signature};
use near_jsonrpc_client::{JsonRpcClient, methods};
use near_jsonrpc_primitives::types::query::QueryResponseKind;
use near_primitives::action::{Action, FunctionCallAction};
use near_primitives::transaction::{
    NonceMode, SignedTransaction, Transaction, TransactionNonce, TransactionV1,
};
use near_primitives::types::{BlockReference, Finality};
use near_primitives::views::{
    ExecutionStatusView, FinalExecutionOutcomeView, FinalExecutionStatus, GasKeyNoncesView,
    QueryRequest, TxExecutionStatus,
};
use near_sdk::PublicKeyHandle;
use near_sdk::base64::{Engine, prelude::BASE64_STANDARD};
use near_sdk::json_types::{Base58CryptoHash, Base64VecU8};
use near_sdk::serde_json::json;
use near_sdk::{AccountId, NearToken, json_types::U128};
use near_workspaces::network::{Mainnet, Sandbox, ValidatorKey};
use near_workspaces::operations::TransactionStatus;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::{Account, AccountDetailsPatch, Contract, Worker};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::OnceCell;

pub struct CompiledWasms {
    pub contract_wasm: Vec<u8>,
    pub chunked_upgrade_wasm: Vec<u8>,
    pub translator_wasm: Vec<u8>,
    pub test_dex_wasm: Vec<u8>,
    pub otc_dex_wasm: Vec<u8>,
    pub xyk_dex_wasm: Vec<u8>,
    pub amp_dex_wasm: Vec<u8>,
    pub xyk_dex_swap_wasm: Vec<u8>,
    pub amp_dex_swap_wasm: Vec<u8>,
    pub ft_wasm: Vec<u8>,
}

static COMPILED_WASMS: OnceCell<CompiledWasms> = OnceCell::const_new();

pub async fn get_compiled_wasms() -> &'static CompiledWasms {
    COMPILED_WASMS
        .get_or_init(|| async {
            let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"));

            let cargo_metadata_output = Command::new("cargo")
                .current_dir(workspace_root)
                .args(["metadata", "--format-version=1", "--no-deps"])
                .output()
                .await
                .unwrap();
            assert!(
                cargo_metadata_output.status.success(),
                "cargo metadata failed: {}",
                String::from_utf8_lossy(&cargo_metadata_output.stderr)
            );
            let cargo_metadata: near_sdk::serde_json::Value =
                near_sdk::serde_json::from_slice(&cargo_metadata_output.stdout).unwrap();
            let target_directory =
                PathBuf::from(cargo_metadata["target_directory"].as_str().unwrap());

            let contract_wasm = match prebuilt_wasm("INTEAR_DEX_ENGINE_WASM") {
                Some(wasm) => wasm,
                None => {
                    println!("Compiling intear-dex");
                    assert!(
                        Command::new("cargo")
                            .current_dir(workspace_root)
                            .args(["near", "build", "non-reproducible-wasm",])
                            .status()
                            .await
                            .unwrap()
                            .success()
                    );
                    std::fs::read(target_directory.join("near/intear_dex.wasm")).unwrap()
                }
            };

            println!("Compiling chunked-upgrade");
            // In a target directory of its own, since cargo-near builds near-sdk with the ABI of
            // the contract, so building both in one would rebuild near-sdk for each of them
            let chunked_upgrade_target_directory = target_directory.join("chunked-upgrade");
            assert!(
                Command::new("cargo")
                    .current_dir(workspace_root)
                    .env("CARGO_TARGET_DIR", &chunked_upgrade_target_directory)
                    .args([
                        "near",
                        "build",
                        "non-reproducible-wasm",
                        "--manifest-path",
                        "chunked-upgrade/Cargo.toml",
                    ])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let chunked_upgrade_wasm = std::fs::read(
                chunked_upgrade_target_directory.join("near/chunked_upgrade/chunked_upgrade.wasm"),
            )
            .unwrap();

            println!("Compiling intear-dex-translator");
            let translator_target_directory = target_directory.join("translator");
            assert!(
                Command::new("cargo")
                    .current_dir(workspace_root)
                    .env("CARGO_TARGET_DIR", &translator_target_directory)
                    .args([
                        "near",
                        "build",
                        "non-reproducible-wasm",
                        "--manifest-path",
                        "translator/Cargo.toml",
                    ])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let translator_wasm = std::fs::read(
                translator_target_directory
                    .join("near/intear_dex_translator/intear_dex_translator.wasm"),
            )
            .unwrap();

            let wasm_directory = target_directory.join("wasm32-unknown-unknown");

            let test_dex_wasm =
                compile_dex(workspace_root, &wasm_directory, "test-dex", "release", &[]).await;
            let otc_dex_wasm =
                compile_dex(workspace_root, &wasm_directory, "otc-dex", "release", &[]).await;
            let xyk_dex_wasm = match prebuilt_wasm("INTEAR_DEX_XYK_WASM") {
                Some(wasm) => wasm,
                None => {
                    compile_dex(workspace_root, &wasm_directory, "xyk-dex", "release", &[]).await
                }
            };
            let amp_dex_wasm = match prebuilt_wasm("INTEAR_DEX_AMP_WASM") {
                Some(wasm) => wasm,
                None => {
                    compile_dex(workspace_root, &wasm_directory, "amp-dex", "release", &[]).await
                }
            };
            let swap_only = ["--no-default-features"];
            let xyk_dex_swap_wasm = match prebuilt_wasm("INTEAR_DEX_XYK_SWAP_WASM") {
                Some(wasm) => wasm,
                None => {
                    compile_dex(
                        workspace_root,
                        &wasm_directory,
                        "xyk-dex",
                        "swap-code",
                        &swap_only,
                    )
                    .await
                }
            };
            let amp_dex_swap_wasm = match prebuilt_wasm("INTEAR_DEX_AMP_SWAP_WASM") {
                Some(wasm) => wasm,
                None => {
                    compile_dex(
                        workspace_root,
                        &wasm_directory,
                        "amp-dex",
                        "swap-code",
                        &swap_only,
                    )
                    .await
                }
            };

            println!("Compilation complete");

            CompiledWasms {
                contract_wasm,
                chunked_upgrade_wasm,
                translator_wasm,
                test_dex_wasm,
                otc_dex_wasm,
                xyk_dex_wasm,
                amp_dex_wasm,
                xyk_dex_swap_wasm,
                amp_dex_swap_wasm,
                ft_wasm: include_bytes!("../assets/ft.wasm").to_vec(),
            }
        })
        .await
}

/// A wasm to test instead of compiling it, from the file that `env_var` names. Lets one test
/// binary measure several builds, such as gas before and after a change.
fn prebuilt_wasm(env_var: &str) -> Option<Vec<u8>> {
    let path = std::env::var_os(env_var)?;
    println!("Using {} from {}", env_var, path.to_string_lossy());
    Some(std::fs::read(&path).unwrap_or_else(|e| {
        panic!("Failed to read {}: {e}", path.to_string_lossy());
    }))
}

async fn compile_dex(
    workspace_root: &Path,
    wasm_directory: &Path,
    package: &str,
    profile: &str,
    cargo_args: &[&str],
) -> Vec<u8> {
    println!(
        "Compiling {package} with {profile} {}",
        cargo_args.join(" ")
    );
    assert!(
        Command::new("cargo")
            .current_dir(workspace_root)
            .args([
                "build",
                &format!("--package={package}"),
                &format!("--profile={profile}"),
                "--target",
                "wasm32-unknown-unknown",
            ])
            .args(cargo_args)
            .status()
            .await
            .unwrap()
            .success()
    );
    let wasm_path = wasm_directory
        .join(profile)
        .join(format!("{}.wasm", package.replace('-', "_")));
    assert!(
        Command::new("wasm-opt")
            .arg("-O")
            .arg(&wasm_path)
            .arg("-o")
            .arg(&wasm_path)
            .status()
            .await
            .unwrap()
            .success()
    );
    std::fs::read(&wasm_path).unwrap()
}

/// Track tokens burnt from a transaction result and add to total_near_burnt.
pub fn track_tokens_burnt(result: &ExecutionFinalResult, total_near_burnt: &mut NearToken) {
    let near_burnt = result
        .outcomes()
        .iter()
        .map(|o| o.tokens_burnt)
        .reduce(|a, b| a.saturating_add(b))
        .unwrap();
    *total_near_burnt = total_near_burnt.saturating_add(near_burnt)
}

/// Assert the balance of a NEP-141 token of an account.
pub async fn assert_ft_balance(
    account: &Account,
    token: Contract,
    amount: U128,
) -> Result<(), Box<dyn std::error::Error>> {
    let balance = token
        .view("ft_balance_of")
        .args_json(json!({
            "account_id": account.id(),
        }))
        .await?
        .json::<U128>()?;
    if balance != amount {
        return Err(format!(
            "FT balance mismatch: expected {}, actual {}",
            amount.0, balance.0
        )
        .into());
    }
    Ok(())
}

/// Returns the balance of NEAR of an account after refunds of unused gas
/// for previous transactions are received.
pub async fn near_balance_after_refunds(sandbox: &Worker<Sandbox>, account: &Account) -> NearToken {
    wait_for_blocks(sandbox, 3).await;
    account.view_account().await.unwrap().balance
}

/// Wait for receipts that are still on the way, without fast-forwarding the
/// sandbox, which tests that share it would notice
pub async fn wait_for_blocks(sandbox: &Worker<Sandbox>, blocks: u64) {
    let height = sandbox.view_block().await.unwrap().height();
    while sandbox.view_block().await.unwrap().height() < height + blocks {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Assert the balance of NEAR of an account.
pub async fn assert_near_balance(
    account: &Account,
    amount: NearToken,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut balance = account.view_account().await?.balance;
    for _ in 0..50 {
        if balance == amount {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        balance = account.view_account().await?.balance;
    }
    Err(format!(
        "NEAR balance mismatch: expected {}, actual {}",
        amount.as_yoctonear(),
        balance.as_yoctonear()
    )
    .into())
}

/// Get the balance of an asset that is custodied by the dex
/// engine contract for a user or a dex.
pub async fn get_inner_asset_balance(
    dex_engine_contract: &Contract,
    of: AccountOrDexId,
    asset: AssetId,
) -> Result<Option<U128>, Box<dyn std::error::Error>> {
    let balance = dex_engine_contract
        .view("asset_balance_of")
        .args_json(json!({
            "of": of,
            "asset_id": asset,
        }))
        .await?
        .json::<Option<U128>>()?;
    Ok(balance)
}

pub async fn get_registered_assets(
    dex_engine_contract: &Contract,
    of: &AccountOrDexId,
    from_index: u32,
    limit: u32,
) -> Result<Vec<(AssetId, U128)>, Box<dyn std::error::Error>> {
    let registered_assets = dex_engine_contract
        .view("registered_assets_of")
        .args_json(json!({
            "account_id": if let AccountOrDexId::Account(account_id) = of {
                Some(account_id)
            } else {
                None
            },
            "dex_id": if let AccountOrDexId::Dex(dex_id) = of {
                Some(dex_id)
            } else {
                None
            },
            "from_index": from_index,
            "limit": limit,
        }))
        .await?
        .json::<Vec<(AssetId, U128)>>()?;
    Ok(registered_assets)
}

/// Assert the balance of an asset that is custodied by the dex
/// engine contract for a user or a dex.
pub async fn assert_inner_asset_balance(
    dex_engine_contract: &Contract,
    of: AccountOrDexId,
    asset: AssetId,
    amount: Option<U128>,
) -> Result<(), Box<dyn std::error::Error>> {
    let balance = get_inner_asset_balance(dex_engine_contract, of, asset).await?;
    if balance != amount {
        return Err(format!(
            "Inner asset balance mismatch: expected {:?}, actual {:?}",
            amount, balance
        )
        .into());
    }
    Ok(())
}

/// Assert the total amount of an asset tracked in custody.
pub async fn assert_total_in_custody(
    dex_engine_contract: &Contract,
    asset: AssetId,
    amount: Option<U128>,
) -> Result<(), Box<dyn std::error::Error>> {
    let total = dex_engine_contract
        .view("total_in_custody")
        .args_json(json!({
            "asset_id": asset,
        }))
        .await?
        .json::<Option<U128>>()?;
    if total != amount {
        return Err(format!(
            "Total in custody mismatch: expected {:?}, actual {:?}",
            amount, total
        )
        .into());
    }
    Ok(())
}

/// Assert that a result is successful, and print the result if it is not.
pub fn assert_success(result: &ExecutionFinalResult) -> Result<(), String> {
    if !result.is_success() {
        println!("{result:#?}");
        return Err("Not successful".to_string());
    }
    Ok(())
}

/// Create a new user account.
pub async fn create_user(sandbox: &Worker<Sandbox>, name: &str) -> (Account, SecretKey) {
    let key = SecretKey::from_random(KeyType::ED25519);
    let account = sandbox
        .create_root_account_subaccount(name.parse().unwrap(), key.to_string().parse().unwrap())
        .await
        .unwrap()
        .result;
    (account, key)
}

/// Storage deposit amount for FT contracts.
fn ft_storage_deposit_amount() -> NearToken {
    "0.00125 NEAR".parse().unwrap()
}

/// Register storage for a user account on an FT contract.
pub async fn ft_storage_deposit(ft: &Contract, account: &Account) {
    account
        .call(ft.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(ft_storage_deposit_amount())
        .max_gas()
        .transact()
        .await
        .unwrap();
}

/// Register storage for another account on an FT contract (e.g., for dex engine contract).
pub async fn ft_storage_deposit_for(ft: &Contract, account: &Account, for_account: &AccountId) {
    account
        .call(ft.id(), "storage_deposit")
        .args_json(json!({
            "account_id": for_account,
        }))
        .deposit(ft_storage_deposit_amount())
        .max_gas()
        .transact()
        .await
        .unwrap();
}

/// Storage deposit amount for users on engine contract.
pub const fn engine_user_storage_deposit() -> NearToken {
    NearToken::from_near(1)
}

/// Storage deposit amount for DEX deployers on engine contract.
pub const fn engine_dex_storage_deposit() -> NearToken {
    NearToken::from_near(20)
}

pub struct DexSetupConfig {
    pub id: String,
    pub code: Vec<u8>,
    pub init_method: Option<(String, Vec<u8>)>,
}

#[derive(Default)]
pub struct TestSetupConfig {
    pub dex: Option<DexSetupConfig>,
    pub register_assets_for_all: bool,
    pub ft_storage_deposit_for_all: bool,
}

pub struct TestContext {
    pub sandbox: Worker<Sandbox>,
    pub dex_engine_contract: Contract,
    pub user1: Account,
    pub user1_key: SecretKey,
    pub user2: Account,
    pub user2_key: SecretKey,
    pub user3: Account,
    pub user3_key: SecretKey,
    pub user4: Account,
    pub user4_key: SecretKey,
    pub user5: Account,
    pub user5_key: SecretKey,
    pub deployer: Account,
    pub ft1: Contract,
    pub ft2: Contract,
    pub ft3: Contract,
}

/// The sandbox that tests share, unless they need one of their own. Dropped
/// when the tests exit, since otherwise near-sandbox stops it, but leaves its
/// data, which grows by gigabytes in a run.
static SHARED_SANDBOX: OnceCell<Mutex<Option<Worker<Sandbox>>>> = OnceCell::const_new();
static TESTS_ON_SHARED_SANDBOX: AtomicUsize = AtomicUsize::new(0);

/// Set up the basic test environment
pub async fn setup_test_environment() -> TestContext {
    setup_test_environment_with_config(TestSetupConfig::default()).await
}

/// Set up the test environment with custom configuration.
pub async fn setup_test_environment_with_config(config: TestSetupConfig) -> TestContext {
    setup_test_environment_on_sandbox(false, config).await
}

/// Set up the test environment on a sandbox of its own instead of the one
/// that tests share, for tests that fast-forward it, which other tests would
/// notice
pub async fn setup_test_environment_on_own_sandbox(config: TestSetupConfig) -> TestContext {
    setup_test_environment_on_sandbox(true, config).await
}

async fn setup_test_environment_on_sandbox(
    own_sandbox: bool,
    config: TestSetupConfig,
) -> TestContext {
    let wasms = get_compiled_wasms().await;
    let sandbox = if own_sandbox {
        near_workspaces::sandbox().await.unwrap()
    } else {
        extern "C" fn drop_shared_sandbox() {
            drop(SHARED_SANDBOX.get().unwrap().lock().unwrap().take());
        }
        let (shared_sandbox_rpc_addr, root_account_id_length) = {
            let shared_sandbox = SHARED_SANDBOX
                .get_or_init(|| async {
                    let shared_sandbox = near_workspaces::sandbox().await.unwrap();
                    assert_eq!(unsafe { libc::atexit(drop_shared_sandbox) }, 0);
                    Mutex::new(Some(shared_sandbox))
                })
                .await
                .lock()
                .unwrap();
            let shared_sandbox = shared_sandbox.as_ref().unwrap();
            (
                shared_sandbox.rpc_addr(),
                shared_sandbox.root_account().unwrap().id().len(),
            )
        };
        // The root account of the test, so that the accounts it creates are its
        // own. As long as the root account of a sandbox of its own, since the
        // storage costs that tests expect depend on the lengths of account ids.
        let test_account_id: AccountId = format!(
            "{:0>1$}",
            TESTS_ON_SHARED_SANDBOX.fetch_add(1, Ordering::Relaxed),
            root_account_id_length,
        )
        .parse()
        .unwrap();
        let test_account_key = near_workspaces::types::SecretKey::from_random(
            near_workspaces::types::KeyType::ED25519,
        );
        // A worker of its own, since the shared one is on the runtime of the
        // test that started the sandbox
        let sandbox = near_workspaces::sandbox()
            .rpc_addr(&shared_sandbox_rpc_addr)
            .validator_key(ValidatorKey::Known(
                test_account_id.clone(),
                test_account_key.clone(),
            ))
            .await
            .unwrap();
        // Patched in with as much NEAR as the root account of a sandbox of its
        // own has, since the root account of the shared sandbox doesn't have
        // that much for each test
        sandbox
            .patch(&test_account_id)
            .account(AccountDetailsPatch::default().balance(NearToken::from_near(1_000_000_000)))
            .access_key(
                test_account_key.public_key(),
                near_workspaces::types::AccessKey::full_access(),
            )
            .transact()
            .await
            .unwrap();
        sandbox
    };
    // The engine can be bigger than the requests that RPCs accept
    let dex_engine_contract = sandbox
        .dev_deploy(&wasms.chunked_upgrade_wasm)
        .await
        .unwrap();
    let deployer = sandbox.dev_create_account().await.unwrap();

    let result = deploy_code_in_chunks(
        &dex_engine_contract,
        &wasms.contract_wasm,
        700_000,
        "new",
        json!({
            "trusted_code_deployer": deployer.id(),
        })
        .to_string()
        .as_bytes(),
    )
    .await;
    assert_success(&result).unwrap();

    setup_test_environment_around_engine(sandbox, dex_engine_contract, deployer, config).await
}

/// Upload `code` in chunks with the chunked upgrade methods of the engine or
/// of chunked-upgrade, and deploy it
pub async fn deploy_code_in_chunks(
    dex_engine_contract: &Contract,
    code: &[u8],
    chunk_size: usize,
    then_call: &str,
    then_call_args: &[u8],
) -> ExecutionFinalResult {
    let chunks = code.chunks(chunk_size).collect::<Vec<_>>();
    let (last_chunk, chunks_before_last) = chunks.split_last().unwrap();
    let mut offset = 0;
    for chunk in chunks_before_last {
        let end = offset + chunk.len();
        let result = dex_engine_contract
            .call("store_code_chunk")
            .args_borsh((
                offset as u32,
                chunk.to_vec(),
                near_sdk::env::sha256_array(&code[..end]),
            ))
            .max_gas()
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
        offset = end;
    }
    dex_engine_contract
        .call("deploy_code_chunks")
        .args_borsh((
            offset as u32,
            last_chunk.to_vec(),
            near_sdk::env::sha256_array(code),
            then_call.to_string(),
            then_call_args.to_vec(),
        ))
        .max_gas()
        .transact()
        .await
        .unwrap()
}

/// Create translator.<engine>, which the engine translates the code of dexes with
pub async fn create_translator(dex_engine_contract: &Contract) {
    let translator = dex_engine_contract
        .as_account()
        .create_subaccount("translator")
        .initial_balance(NearToken::from_near(20))
        .transact()
        .await
        .unwrap()
        .into_result()
        .unwrap();
    translator
        .deploy(&get_compiled_wasms().await.translator_wasm)
        .await
        .unwrap()
        .into_result()
        .unwrap();
}

/// Set up the test environment around dex.intear.near with its mainnet state.
pub async fn setup_test_environment_with_mainnet_engine(config: TestSetupConfig) -> TestContext {
    let sandbox = near_workspaces::sandbox().await.unwrap();
    let [dex_engine_contract] = import_mainnet_contracts(&sandbox, ["dex.intear.near"]).await;
    // The dexes of this repo need its engine, which migrates the mainnet state
    let result = deploy_code_in_chunks(
        &dex_engine_contract,
        &get_compiled_wasms().await.contract_wasm,
        700_000,
        "migrate",
        b"{}",
    )
    .await;
    assert_success(&result).unwrap();

    let deployer_id: AccountId = xyk_dex_types::CAN_MIGRATE.to_owned();
    let deployer_key =
        near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    sandbox
        .patch(&deployer_id)
        .account(AccountDetailsPatch::default().balance(NearToken::from_near(1_000)))
        .access_key(
            deployer_key.public_key(),
            near_workspaces::types::AccessKey::full_access(),
        )
        .transact()
        .await
        .unwrap();
    let deployer = Account::from_secret_key(deployer_id, deployer_key, &sandbox);

    setup_test_environment_around_engine(sandbox, dex_engine_contract, deployer, config).await
}

async fn setup_test_environment_around_engine(
    sandbox: Worker<Sandbox>,
    dex_engine_contract: Contract,
    deployer: Account,
    config: TestSetupConfig,
) -> TestContext {
    let wasms = get_compiled_wasms().await;

    create_translator(&dex_engine_contract).await;

    let (user1, user1_key) = create_user(&sandbox, "user1").await;
    let (user2, user2_key) = create_user(&sandbox, "user2").await;
    let (user3, user3_key) = create_user(&sandbox, "user3").await;
    let (user4, user4_key) = create_user(&sandbox, "user4").await;
    let (user5, user5_key) = create_user(&sandbox, "user5").await;

    let ft_total_supply = NearToken::from_near(1_000_000_000_000);

    let ft1 = sandbox
        .create_root_account_subaccount_and_deploy(
            "ft1".parse().unwrap(),
            SecretKey::from_random(KeyType::ED25519)
                .to_string()
                .parse()
                .unwrap(),
            &wasms.ft_wasm,
        )
        .await
        .unwrap()
        .result;
    ft1.call("new_default_meta")
        .args_json(json!({
            "owner_id": deployer.id(),
            "total_supply": U128(ft_total_supply.as_yoctonear()),
        }))
        .max_gas()
        .transact()
        .await
        .unwrap();

    let ft2 = sandbox
        .create_root_account_subaccount_and_deploy(
            "ft2".parse().unwrap(),
            SecretKey::from_random(KeyType::ED25519)
                .to_string()
                .parse()
                .unwrap(),
            &wasms.ft_wasm,
        )
        .await
        .unwrap()
        .result;
    ft2.call("new_default_meta")
        .args_json(json!({
            "owner_id": deployer.id(),
            "total_supply": U128(ft_total_supply.as_yoctonear()),
        }))
        .max_gas()
        .transact()
        .await
        .unwrap();

    let ft3 = sandbox
        .create_root_account_subaccount_and_deploy(
            "ft3".parse().unwrap(),
            SecretKey::from_random(KeyType::ED25519)
                .to_string()
                .parse()
                .unwrap(),
            &wasms.ft_wasm,
        )
        .await
        .unwrap()
        .result;
    ft3.call("new_default_meta")
        .args_json(json!({
            "owner_id": deployer.id(),
            "total_supply": U128(ft_total_supply.as_yoctonear()),
        }))
        .max_gas()
        .transact()
        .await
        .unwrap();

    let all_accounts = [&user1, &user2, &user3, &user4, &user5, &deployer];
    let all_fts = [&ft1, &ft2, &ft3];

    if config.ft_storage_deposit_for_all {
        for ft in &all_fts {
            ft_storage_deposit_for(ft, ft.as_account(), dex_engine_contract.id()).await;
            for account in &all_accounts {
                ft_storage_deposit(ft, account).await;
            }
        }
    }

    if config.register_assets_for_all {
        let asset_ids = vec![
            AssetId::Near,
            AssetId::Nep141(ft1.id().clone()),
            AssetId::Nep141(ft2.id().clone()),
            AssetId::Nep141(ft3.id().clone()),
        ];
        for account in &all_accounts {
            let result = account
                .call(dex_engine_contract.id(), "storage_deposit")
                .max_gas()
                .deposit(engine_user_storage_deposit())
                .args_json(json!({}))
                .transact()
                .await
                .unwrap();
            assert_success(&result).unwrap();

            let result = account
                .call(dex_engine_contract.id(), "register_assets")
                .max_gas()
                .deposit(NearToken::from_yoctonear(1))
                .args_json(json!({
                    "asset_ids": asset_ids,
                    "for": AccountOrDexId::Account(account.id().clone()),
                }))
                .transact()
                .await
                .unwrap();
            assert_success(&result).unwrap();
        }
    }

    if let Some(dex_config) = config.dex {
        let dex_id = DexId {
            deployer: deployer.id().clone(),
            id: dex_config.id.clone(),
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
                "last_part_of_id": dex_config.id,
                "code_base64": BASE64_STANDARD.encode(&dex_config.code),
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();

        if config.register_assets_for_all {
            let asset_ids = vec![
                AssetId::Near,
                AssetId::Nep141(ft1.id().clone()),
                AssetId::Nep141(ft2.id().clone()),
                AssetId::Nep141(ft3.id().clone()),
            ];
            let result = deployer
                .call(dex_engine_contract.id(), "register_assets")
                .max_gas()
                .deposit(NearToken::from_yoctonear(1))
                .args_json(json!({
                    "asset_ids": asset_ids,
                    "for": AccountOrDexId::Dex(dex_id.clone()),
                }))
                .transact()
                .await
                .unwrap();
            assert_success(&result).unwrap();
        }

        if let Some((method, args)) = dex_config.init_method {
            let result = deployer
                .call(dex_engine_contract.id(), "dex_call")
                .max_gas()
                .deposit(NearToken::from_yoctonear(1))
                .args_json(json!({
                    "dex_id": dex_id.clone(),
                    "method": method,
                    "args": BASE64_STANDARD.encode(&args),
                    "attached_assets": {},
                }))
                .transact()
                .await
                .unwrap();
            assert_success(&result).unwrap();
        }
    }

    TestContext {
        sandbox,
        dex_engine_contract,
        user1,
        user1_key,
        user2,
        user2_key,
        user3,
        user3_key,
        user4,
        user4_key,
        user5,
        user5_key,
        deployer,
        ft1,
        ft2,
        ft3,
    }
}

/// Allow an account to deploy dex code
pub async fn set_trusted_code_deployer(
    dex_engine_contract: &Contract,
    current: &Account,
    new: &Account,
) {
    let result = current
        .call(dex_engine_contract.id(), "set_trusted_code_deployer")
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "account_id": new.id(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
}

pub async fn mainnet() -> Worker<Mainnet> {
    near_workspaces::mainnet()
        .rpc_addr(&std::env::var("RPC_URL").unwrap_or_else(|_| "https://rpc.intea.rs".to_string()))
        .await
        .unwrap()
}

/// The code that `account_id` has on mainnet now
pub async fn mainnet_code(account_id: &str) -> Vec<u8> {
    mainnet()
        .await
        .view_code(&account_id.parse().unwrap())
        .await
        .unwrap()
}

/// Import contracts of mainnet into the sandbox with their code and all of their state, as of
/// the latest block
pub async fn import_mainnet_contracts<const COUNT: usize>(
    sandbox: &Worker<Sandbox>,
    account_ids: [&str; COUNT],
) -> [Contract; COUNT] {
    let mainnet = mainnet().await;
    let block_height = mainnet.view_block().await.unwrap().height();
    let mut contracts = Vec::new();
    for account_id in account_ids {
        let account_id: AccountId = account_id.parse().unwrap();
        let mainnet_state = mainnet
            .view_state(&account_id)
            .block_height(block_height)
            .await
            .unwrap();
        let contract = sandbox
            .import_contract(&account_id, &mainnet)
            .block_height(block_height)
            .transact()
            .await
            .unwrap();
        let mut batches = Vec::new();
        let mut current_batch = Vec::new();
        let mut current_batch_size: usize = 0;
        const MAX_BATCH_SIZE: usize = 50000;
        for (key, value) in mainnet_state.iter() {
            current_batch.push((key.as_slice(), value.as_slice()));
            current_batch_size += 40 + key.len() + value.len();
            if current_batch_size >= MAX_BATCH_SIZE {
                batches.push(current_batch);
                current_batch = Vec::new();
                current_batch_size = 0;
            }
        }
        batches.push(current_batch);
        for batch in batches {
            sandbox
                .patch(&account_id)
                .states(batch)
                .transact()
                .await
                .unwrap();
        }
        contracts.push(contract);
    }
    contracts
        .try_into()
        .unwrap_or_else(|_| unreachable!("One contract is imported for each account id"))
}

/// An account of mainnet in the sandbox, with NEAR and a key of the test's
pub async fn mainnet_account(sandbox: &Worker<Sandbox>, account_id: &AccountId) -> Account {
    let key =
        near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    sandbox
        .patch(account_id)
        .account(AccountDetailsPatch::default().balance(NearToken::from_near(1_000)))
        .access_key(
            key.public_key(),
            near_workspaces::types::AccessKey::full_access(),
        )
        .transact()
        .await
        .unwrap();
    Account::from_secret_key(account_id.clone(), key, sandbox)
}

/// Create `pause.slimedragon.near`, which is allowed to pause the dex engine.
pub async fn create_pauser(sandbox: &Worker<Sandbox>) -> Account {
    let account_id: AccountId = "pause.slimedragon.near".parse().unwrap();
    let key =
        near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    sandbox
        .patch(&account_id)
        .account(AccountDetailsPatch::default().balance(NearToken::from_near(100)))
        .access_key(
            key.public_key(),
            near_workspaces::types::AccessKey::full_access(),
        )
        .transact()
        .await
        .unwrap();
    Account::from_secret_key(account_id, key, sandbox)
}

/// Pause or unpause the dex engine
pub async fn set_paused(dex_engine_contract: &Contract, pauser: &Account, paused: bool) {
    let result = pauser
        .call(
            dex_engine_contract.id(),
            if paused { "pause" } else { "unpause" },
        )
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
}

pub async fn is_paused(dex_engine_contract: &Contract) -> Result<bool, Box<dyn std::error::Error>> {
    let paused = dex_engine_contract
        .view("is_paused")
        .args_json(json!({}))
        .await?
        .json::<bool>()?;
    Ok(paused)
}

/// Get the sum of storage balances of all users and all dexes.
pub async fn get_total_storage_balances(
    dex_engine_contract: &Contract,
) -> Result<TotalStorageBalances, Box<dyn std::error::Error>> {
    let total_storage_balances = dex_engine_contract
        .view("total_storage_balances")
        .args_json(json!({}))
        .await?
        .json::<TotalStorageBalances>()?;
    Ok(total_storage_balances)
}

/// Get the storage balance of a user.
pub async fn get_storage_balance(
    dex_engine_contract: &Contract,
    account_id: &AccountId,
) -> Result<Option<StorageBalance>, Box<dyn std::error::Error>> {
    let storage_balance = dex_engine_contract
        .view("storage_balance_of")
        .args_json(json!({
            "account_id": account_id,
        }))
        .await?
        .json::<Option<StorageBalance>>()?;
    Ok(storage_balance)
}

/// Get the storage balance of a dex.
pub async fn get_dex_storage_balance(
    dex_engine_contract: &Contract,
    dex_id: &DexId,
) -> Result<Option<StorageBalance>, Box<dyn std::error::Error>> {
    let storage_balance = dex_engine_contract
        .view("dex_storage_balance_of")
        .args_json(json!({
            "dex_id": dex_id,
        }))
        .await?
        .json::<Option<StorageBalance>>()?;
    Ok(storage_balance)
}

/// Assert that the sum of storage balances of all users and all dexes
/// equals the sum of storage balances of the given accounts and dexes,
/// which must be all accounts and dexes that have a storage balance.
pub async fn assert_total_storage_balances(
    dex_engine_contract: &Contract,
    accounts: &[&AccountId],
    dexes: &[&DexId],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut users_total = NearToken::from_yoctonear(0);
    let mut users_available = NearToken::from_yoctonear(0);
    for account_id in accounts {
        if let Some(storage_balance) = get_storage_balance(dex_engine_contract, account_id).await? {
            users_total = users_total.saturating_add(storage_balance.total);
            users_available = users_available.saturating_add(storage_balance.available);
        }
    }
    let mut dexes_total = NearToken::from_yoctonear(0);
    let mut dexes_available = NearToken::from_yoctonear(0);
    for dex_id in dexes {
        if let Some(storage_balance) = get_dex_storage_balance(dex_engine_contract, dex_id).await? {
            dexes_total = dexes_total.saturating_add(storage_balance.total);
            dexes_available = dexes_available.saturating_add(storage_balance.available);
        }
    }
    let total_storage_balances = get_total_storage_balances(dex_engine_contract).await?;
    if total_storage_balances.users.total != users_total
        || total_storage_balances.users.available != users_available
        || total_storage_balances.dexes.total != dexes_total
        || total_storage_balances.dexes.available != dexes_available
    {
        return Err(format!(
            "Total storage balances mismatch: expected users {}/{}, dexes {}/{}, actual users {}/{}, dexes {}/{}",
            users_total.as_yoctonear(),
            users_available.as_yoctonear(),
            dexes_total.as_yoctonear(),
            dexes_available.as_yoctonear(),
            total_storage_balances.users.total.as_yoctonear(),
            total_storage_balances.users.available.as_yoctonear(),
            total_storage_balances.dexes.total.as_yoctonear(),
            total_storage_balances.dexes.available.as_yoctonear(),
        )
        .into());
    }
    Ok(())
}

/// Assert that `untracked_near()` equals the NEAR balance of the dex engine
/// minus NEAR in custody, storage balances, and storage that storage
/// balances don't pay for. Returns the untracked NEAR.
pub async fn assert_untracked_near(
    dex_engine_contract: &Contract,
) -> Result<NearToken, Box<dyn std::error::Error>> {
    let account = dex_engine_contract.view_account().await?;
    let total_storage_balances = get_total_storage_balances(dex_engine_contract).await?;
    let near_in_custody = dex_engine_contract
        .view("total_in_custody")
        .args_json(json!({
            "asset_id": AssetId::Near,
        }))
        .await?
        .json::<Option<U128>>()?
        .map_or(0, |amount| amount.0);
    let storage_balances_total = total_storage_balances
        .users
        .total
        .saturating_add(total_storage_balances.dexes.total);
    let storage_paid_by_storage_balances = storage_balances_total
        .saturating_sub(total_storage_balances.users.available)
        .saturating_sub(total_storage_balances.dexes.available);
    let storage_locked = near_sdk::env::storage_byte_cost()
        .checked_mul(account.storage_usage as u128)
        .unwrap();
    let expected = account
        .balance
        .checked_sub(NearToken::from_yoctonear(near_in_custody))
        .and_then(|b| b.checked_sub(storage_balances_total))
        .and_then(|b| {
            b.checked_sub(storage_locked.saturating_sub(storage_paid_by_storage_balances))
        })
        .ok_or("NEAR deficit")?;
    let untracked_near = dex_engine_contract
        .view("untracked_near")
        .args_json(json!({}))
        .await?
        .json::<NearToken>()?;
    if untracked_near != expected {
        return Err(format!(
            "Untracked NEAR mismatch: expected {}, actual {}",
            expected.as_yoctonear(),
            untracked_near.as_yoctonear()
        )
        .into());
    }
    Ok(untracked_near)
}

/// A JSON-RPC client of the sandbox with connections of its own. The clients
/// of `JsonRpcClient::connect` share their connections between all tests,
/// and a connection fails a request when the test that opened it ends, which
/// another test on the shared sandbox can be waiting on.
pub fn sandbox_rpc_client(sandbox: &Worker<Sandbox>) -> JsonRpcClient {
    JsonRpcClient::new_client().connect(sandbox.rpc_addr())
}

/// The fee discount signed by `signer` for the engine `engine_contract_id` on `chain_id`
pub fn sign_fee_discount(
    discount: FeeDiscount,
    signer: &SecretKey,
    chain_id: &str,
    engine_contract_id: &AccountId,
) -> SignedFeeDiscount {
    let signature_payload = FeeDiscountSignaturePayload {
        chain_id: chain_id.to_string(),
        engine_contract_id: engine_contract_id.clone(),
        discount: discount.clone(),
    };
    SignedFeeDiscount {
        discount,
        signature: signature_of_payload(signer, &signature_payload),
    }
}

/// Of sha256(borsh(`payload`)) by `signer`, as the engine verifies it
fn signature_of_payload(
    signer: &SecretKey,
    payload: &impl near_sdk::borsh::BorshSerialize,
) -> Base64VecU8 {
    let hash = near_sdk::env::sha256_array(near_sdk::borsh::to_vec(payload).unwrap());
    Base64VecU8(match signer.sign(&hash) {
        Signature::ED25519(signature) => signature.to_bytes().to_vec(),
        Signature::SECP256K1(signature) => <[u8; 65]>::from(signature).to_vec(),
        Signature::MLDSA65(signature) => signature.0.to_vec(),
    })
}

/// The response to `request` as the oracle that has `oracle_key`, resuming the operations of
/// `nonces`, signed by `signer` for the engine `engine_contract_id` on `chain_id`
pub fn respond_to_oracle_request(
    oracle_key: &SecretKey,
    signer: &SecretKey,
    chain_id: &str,
    engine_contract_id: &AccountId,
    request: &[u8],
    response: Vec<u8>,
    nonces: Vec<Base64VecU8>,
) -> Operation {
    let signature_payload = OracleResponseSignaturePayload {
        chain_id: chain_id.to_string(),
        engine_contract_id: engine_contract_id.clone(),
        request_hash: Base58CryptoHash::from(near_sdk::env::sha256_array(request)),
        response: Base64VecU8(response),
        nonces,
    };
    let signature = signature_of_payload(signer, &signature_payload);
    Operation::RespondToOracleRequest {
        oracle_key: oracle_key.public_key().to_string().parse().unwrap(),
        request_hash: signature_payload.request_hash,
        response: signature_payload.response,
        nonces: signature_payload.nonces,
        signature,
    }
}

pub fn operations_hash(operations: &[Operation]) -> Base58CryptoHash {
    near_sdk::env::sha256_array(near_sdk::borsh::to_vec(operations).unwrap()).into()
}

pub async fn set_fee_discount_signer(
    dex_engine_contract: &Contract,
    signer: Option<&SecretKey>,
) -> ExecutionFinalResult {
    dex_engine_contract
        .call("set_fee_discount_signer")
        .max_gas()
        .args_json(json!({
            "fee_discount_signer": signer.map(|signer| signer.public_key().to_string()),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await
        .unwrap()
}

pub fn oracle_key_handle(oracle_key: &SecretKey) -> PublicKeyHandle {
    PublicKeyHandle::from(
        oracle_key
            .public_key()
            .to_string()
            .parse::<near_sdk::PublicKey>()
            .unwrap(),
    )
}

/// Call the dex engine in a transaction that `key`, a gas key of the engine
/// account such as an oracle key, signs. near-workspaces can't sign with gas keys.
pub async fn call_engine_with_gas_key(
    sandbox: &Worker<Sandbox>,
    dex_engine_contract: &Contract,
    key: &SecretKey,
    method_name: &str,
    args: near_sdk::serde_json::Value,
) -> FinalExecutionOutcomeView {
    let client = sandbox_rpc_client(sandbox);
    let QueryResponseKind::GasKeyNonces(GasKeyNoncesView { nonces }) = client
        .call(methods::query::RpcQueryRequest {
            block_reference: BlockReference::Finality(Finality::None),
            request: QueryRequest::ViewGasKeyNonces {
                account_id: dex_engine_contract.id().clone(),
                public_key: key.public_key(),
            },
        })
        .await
        .unwrap()
        .kind
    else {
        panic!("{} is not a gas key", key.public_key());
    };
    let block_hash = client
        .call(methods::block::RpcBlockRequest {
            block_reference: BlockReference::Finality(Finality::None),
        })
        .await
        .unwrap()
        .header
        .hash;
    let transaction = Transaction::V1(TransactionV1 {
        signer_id: dex_engine_contract.id().clone(),
        public_key: key.public_key(),
        nonce: TransactionNonce::from_nonce_and_index(nonces[0] + 1, 0),
        receiver_id: dex_engine_contract.id().clone(),
        block_hash,
        actions: vec![Action::FunctionCall(Box::new(FunctionCallAction {
            method_name: method_name.to_string(),
            args: args.to_string().into_bytes(),
            gas: near_primitives::types::Gas::from_teragas(300),
            deposit: NearToken::ZERO,
        }))],
        nonce_mode: NonceMode::Monotonic,
    });
    let signature = key.sign(transaction.get_hash_and_size().0.as_ref());
    client
        .call(methods::broadcast_tx_commit::RpcBroadcastTxCommitRequest {
            signed_transaction: SignedTransaction::new(signature, transaction),
        })
        .await
        .unwrap()
}

/// `account` that signs its transactions with `key`
pub fn signing_with(account: &Account, key: &SecretKey) -> Account {
    let mut account = account.clone();
    account.set_secret_key(key.to_string().parse().unwrap());
    account
}

/// Add an oracle key of `key_type` to the dex engine with `deposit` for its
/// storage and gas, whose fees `payer` takes, with its storage balance paying
/// for the record of it. The key signs the transaction that creates it, as a
/// full access key of `payer`, which it stays.
pub async fn create_oracle_key(
    dex_engine_contract: &Contract,
    payer: &Account,
    key_type: KeyType,
    deposit: NearToken,
) -> SecretKey {
    let oracle_key = SecretKey::from_random(key_type);
    let result = payer
        .batch(payer.id())
        .add_key(
            oracle_key.public_key().to_string().parse().unwrap(),
            near_workspaces::types::AccessKey::full_access(),
        )
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let result = signing_with(payer, &oracle_key)
        .call(dex_engine_contract.id(), "create_oracle_key")
        .max_gas()
        .deposit(deposit)
        .args_json(json!({
            "oracle_key": oracle_key.public_key(),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    oracle_key
}

/// Set what the oracle of `oracle_key` takes for a request in each asset, as its fee receiver
pub async fn set_oracle_fees(
    dex_engine_contract: &Contract,
    fee_receiver: &Account,
    oracle_key: &SecretKey,
    fees: &[(AssetId, u128)],
) -> ExecutionFinalResult {
    fee_receiver
        .call(dex_engine_contract.id(), "set_oracle_fees")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "oracle_key": oracle_key_handle(oracle_key),
            "fees": fees
                .iter()
                .map(|(asset_id, fee)| (asset_id.clone(), U128(*fee)))
                .collect::<HashMap<_, _>>(),
        }))
        .transact()
        .await
        .unwrap()
}

/// Set where the engine sends protocol fees, as the engine itself
pub async fn set_staking_contract(
    dex_engine_contract: &Contract,
    staking_contract: &StakingContract,
) -> ExecutionFinalResult {
    dex_engine_contract
        .as_account()
        .call(dex_engine_contract.id(), "set_staking_contract")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "staking_contract": staking_contract }))
        .transact()
        .await
        .unwrap()
}

/// Set how the engine swaps the protocol fees in `asset_id`, as the engine itself
pub async fn set_protocol_fee_route(
    dex_engine_contract: &Contract,
    asset_id: &AssetId,
    route: &ProtocolFeeRoute,
) -> ExecutionFinalResult {
    dex_engine_contract
        .as_account()
        .call(dex_engine_contract.id(), "set_protocol_fee_route")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({ "asset_id": asset_id, "route": route }))
        .transact()
        .await
        .unwrap()
}

pub async fn get_protocol_fee_balances(dex_engine_contract: &Contract) -> HashMap<AssetId, u128> {
    dex_engine_contract
        .view("get_protocol_fee_balances")
        .await
        .unwrap()
        .json::<HashMap<AssetId, TokenAmount>>()
        .unwrap()
        .into_iter()
        .map(|(asset_id, balance)| (asset_id, balance.get()))
        .collect()
}

/// The result of `waiting` once every receipt of its transaction ran. Awaiting a transaction
/// only waits for its result, which receipts that don't lead to it run after, like the refund of
/// a deposit that waited for an oracle.
pub async fn executed(
    sandbox: &Worker<Sandbox>,
    waiting: TransactionStatus,
) -> ExecutionFinalResult {
    let query = methods::tx::RpcTransactionStatusRequest {
        transaction_info: methods::tx::TransactionInfo::TransactionId {
            tx_hash: near_primitives::hash::CryptoHash(waiting.hash().0),
            sender_account_id: waiting.sender_id().clone(),
        },
        wait_until: TxExecutionStatus::Executed,
    };
    sandbox_rpc_client(sandbox).call(query).await.unwrap();
    waiting.await.unwrap()
}

/// The operations of `transactions`, sent with `transact_async`, that wait for
/// `request`, by the `nonce` of their `oracle_request` events, once all of them
/// started waiting
pub async fn waiting_for_oracle_request(
    sandbox: &Worker<Sandbox>,
    transactions: &[&TransactionStatus],
    request: &[u8],
) -> Vec<Base64VecU8> {
    // At once, since operations stop waiting after 200 blocks
    let mut queries = tokio::task::JoinSet::new();
    for transaction in transactions {
        let client = sandbox_rpc_client(sandbox);
        let query = methods::tx::RpcTransactionStatusRequest {
            transaction_info: methods::tx::TransactionInfo::TransactionId {
                tx_hash: near_primitives::hash::CryptoHash(transaction.hash().0),
                sender_account_id: transaction.sender_id().clone(),
            },
            wait_until: TxExecutionStatus::None,
        };
        let request = request.to_vec();
        queries.spawn(async move {
            // Asks again until the sandbox, which is slow with many transactions
            // at once, runs the transaction
            for _ in 0..100 {
                match client.call(&query).await {
                    Ok(response) => {
                        let waiting = response
                            .final_execution_outcome
                            .into_iter()
                            .flat_map(|outcome| outcome.into_outcome().receipts_outcome)
                            .flat_map(|receipt| receipt.outcome.logs)
                            .filter_map(|log| {
                                let event = log.strip_prefix("EVENT_JSON:")?;
                                let Ok(IntearDexEvent::OracleRequest {
                                    request: event_request,
                                    nonce,
                                    ..
                                }) = near_sdk::serde_json::from_str(event)
                                else {
                                    return None;
                                };
                                (event_request.0 == request).then_some(nonce)
                            })
                            .collect::<Vec<_>>();
                        if !waiting.is_empty() {
                            return waiting;
                        }
                    }
                    Err(err) => println!("Asking again after: {err}"),
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            panic!("Operations didn't start waiting for the request");
        });
    }
    queries.join_all().await.into_iter().flatten().collect()
}

/// Assert that the oracle transaction and all of its receipts succeeded
pub fn assert_gas_key_call_success(outcome: &FinalExecutionOutcomeView) -> Result<(), String> {
    let failed = !matches!(outcome.status, FinalExecutionStatus::SuccessValue(_))
        || outcome
            .receipts_outcome
            .iter()
            .any(|receipt| matches!(receipt.outcome.status, ExecutionStatusView::Failure(_)));
    if failed {
        println!("{outcome:#?}");
        return Err("Not successful".to_string());
    }
    Ok(())
}

/// Respond to `request` with `response` with `oracle_key`, resuming the operations of `nonces`
pub async fn oracle_respond(
    sandbox: &Worker<Sandbox>,
    dex_engine_contract: &Contract,
    oracle_key: &SecretKey,
    request: &[u8],
    response: Vec<u8>,
    nonces: Vec<Base64VecU8>,
) -> FinalExecutionOutcomeView {
    call_engine_with_gas_key(
        sandbox,
        dex_engine_contract,
        oracle_key,
        "oracle_respond",
        json!({
            "request_hash": Base58CryptoHash::from(near_sdk::env::sha256_array(request)),
            "response": Base64VecU8(response),
            "nonces": nonces,
        }),
    )
    .await
}
