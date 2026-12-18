use std::collections::BTreeMap;
use std::num::NonZeroU32;

use color_eyre::eyre::{Context, bail};
use intear_dex_common::{AssetId, DexId, TokenAmount};
use intear_dex_types::{AccountOrDexId, ProtocolFeeRoute, StakingContract};
use near_cli_rs::common::JsonRpcClientExt;
use near_cli_rs::config::NetworkConfig;
use near_jsonrpc_client::methods::block::RpcBlockRequest;
use near_jsonrpc_client::methods::query::RpcQueryRequest;
use near_jsonrpc_primitives::types::query::QueryResponseKind;
use near_primitives::types::{AccountId, BlockId, BlockReference, StoreKey};
use near_primitives::views::{AccessKeyPermissionView, BlockView, QueryRequest, ViewStateResult};
use near_sdk::json_types::{Base64VecU8, U128};
use near_sdk::{NearToken, PublicKey};
use serde_json::json;

use crate::deployment::ENGINE_ACCOUNT_ID;
use crate::errors;

#[derive(serde::Deserialize)]
pub struct StorageBalance {
    pub total: NearToken,
    pub available: NearToken,
}

#[derive(serde::Deserialize)]
pub struct TotalStorageBalances {
    pub users: StorageBalance,
    pub dexes: StorageBalance,
}

pub fn engine_exists(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<bool> {
    let engine_account = super::account::view_account(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
    )?;
    Ok(engine_account.is_some())
}

/// The block that `block_reference` points to, once the engine is known to
/// exist in it
pub fn engine_block(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<BlockView> {
    let block = network_config
        .json_rpc_client()
        .blocking_call(RpcBlockRequest {
            block_reference: block_reference.clone(),
        })
        .map_err(color_eyre::eyre::Report::new)
        .wrap_err_with(|| {
            format!(
                "Couldn't get the block to read from on network {} (RPC {})",
                network_config.network_name, network_config.rpc_url
            )
        })?;
    if !engine_exists(
        network_config,
        &BlockReference::BlockId(BlockId::Hash(block.header.hash)),
    )? {
        bail!(
            "{ENGINE_ACCOUNT_ID} doesn't exist on network {} (RPC {})",
            network_config.network_name,
            network_config.rpc_url
        );
    }
    Ok(block)
}

/// Pins `block_reference` to a block hash, so that every view of one command
/// reads the same state, and checks that the engine exists in that block.
pub fn engine_view_block(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<BlockReference> {
    let block = engine_block(network_config, block_reference)?;
    Ok(BlockReference::BlockId(BlockId::Hash(block.header.hash)))
}

pub fn is_paused(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<bool> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "is_paused",
        json!({}),
    )
}

/// Whether the engine's code is from before it took protocol fees, so its state is without the
/// staking contract and protocol fees, which `migrate` of the code with them adds, and it can't run
/// dex code that asks it which assets it takes protocol fees in
pub fn is_before_protocol_fees(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<bool> {
    let staking_contract = super::view_function_result(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_staking_contract",
        serde_json::to_vec(&json!({}))?,
    )?;
    Ok(staking_contract.is_none())
}

/// Whether the engine's code is from before it took fee discounts, so its state is without the
/// fee discount signer, which `migrate` of the code with it adds, and it can't run dex code that
/// reads fee discounts from it
pub fn is_before_fee_discounts(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<bool> {
    let fee_discount_signer = super::view_function_result(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_fee_discount_signer",
        serde_json::to_vec(&json!({}))?,
    )?;
    Ok(fee_discount_signer.is_none())
}

pub fn trusted_code_deployer(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<AccountId> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_trusted_code_deployer",
        json!({}),
    )
}

/// The key that signs fee discounts on the engine, if any
pub fn fee_discount_signer(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<Option<PublicKey>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_fee_discount_signer",
        json!({}),
    )
}

/// Where the engine sends what protocol fees were swapped for, if it's set
pub fn staking_contract(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<Option<StakingContract>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_staking_contract",
        json!({}),
    )
}

/// The protocol fees that the engine holds, in every asset that dexes take them in
pub fn protocol_fee_balances(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<BTreeMap<AssetId, TokenAmount>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_protocol_fee_balances",
        json!({}),
    )
}

/// How the engine swaps the protocol fees in each asset for the staking token
pub fn protocol_fee_routes(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<BTreeMap<AssetId, ProtocolFeeRoute>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "get_protocol_fee_routes",
        json!({}),
    )
}

pub fn total_storage_balances(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<TotalStorageBalances> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "total_storage_balances",
        json!({}),
    )
}

pub fn total_in_custody(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    asset_id: &AssetId,
) -> color_eyre::eyre::Result<Option<U128>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "total_in_custody",
        json!({ "asset_id": asset_id }),
    )
}

pub fn untracked_near(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<NearToken> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "untracked_near",
        json!({}),
    )
}

pub fn registered_assets_of(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    owner: &AccountOrDexId,
) -> color_eyre::eyre::Result<Vec<(AssetId, U128)>> {
    const PAGE_SIZE: u32 = 100;
    let mut registered_assets = Vec::new();
    loop {
        let from_index = u32::try_from(registered_assets.len())?;
        let page: Vec<(AssetId, U128)> = super::view_json(
            network_config,
            block_reference,
            &ENGINE_ACCOUNT_ID.to_owned(),
            "registered_assets_of",
            json!({
                "account_id": if let AccountOrDexId::Account(account_id) = owner { Some(account_id) } else { None },
                "dex_id": if let AccountOrDexId::Dex(dex_id) = owner { Some(dex_id) } else { None },
                "from_index": from_index,
                "limit": PAGE_SIZE,
            }),
        )?;
        let is_last_page = page.len() < PAGE_SIZE as usize;
        registered_assets.extend(page);
        if is_last_page {
            return Ok(registered_assets);
        }
    }
}

/// Whether an account or a dex has balances on the engine yet, which the
/// first registration for it creates
pub fn has_registered_assets(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    owner: &AccountOrDexId,
) -> color_eyre::eyre::Result<bool> {
    let first_asset: Vec<(AssetId, U128)> = super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "registered_assets_of",
        json!({
            "account_id": if let AccountOrDexId::Account(account_id) = owner { Some(account_id) } else { None },
            "dex_id": if let AccountOrDexId::Dex(dex_id) = owner { Some(dex_id) } else { None },
            "from_index": 0,
            "limit": 1,
        }),
    )?;
    Ok(!first_asset.is_empty())
}

pub fn asset_balance_of(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    owner: &AccountOrDexId,
    asset_id: &AssetId,
) -> color_eyre::eyre::Result<Option<U128>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "asset_balance_of",
        json!({ "of": owner, "asset_id": asset_id }),
    )
}

pub fn storage_balance_of(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    account_id: &AccountId,
) -> color_eyre::eyre::Result<Option<StorageBalance>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "storage_balance_of",
        json!({ "account_id": account_id }),
    )
}

pub fn dex_storage_balance_of(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
) -> color_eyre::eyre::Result<Option<StorageBalance>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_storage_balance_of",
        json!({ "dex_id": dex_id }),
    )
}

pub fn minimum_dex_storage_deposit(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<NearToken> {
    #[derive(serde::Deserialize)]
    struct StorageBalanceBounds {
        min: NearToken,
    }
    let bounds: StorageBalanceBounds = super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_storage_balance_bounds",
        json!({}),
    )?;
    Ok(bounds.min)
}

pub fn minimum_storage_deposit(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<NearToken> {
    #[derive(serde::Deserialize)]
    struct StorageBalanceBounds {
        min: NearToken,
    }
    let bounds: StorageBalanceBounds = super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "storage_balance_bounds",
        json!({}),
    )?;
    Ok(bounds.min)
}

/// The engine has no view for whether a dex exists, but `dex_view` looks up
/// the dex's code before the method, and no dex has a method without a name
pub fn dex_exists(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
) -> color_eyre::eyre::Result<bool> {
    let nameless_method_view = super::view_json::<Base64VecU8>(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_view",
        json!({
            "dex_id": dex_id,
            "method": "",
            "args": Base64VecU8(Vec::new()),
        }),
    );
    match nameless_method_view {
        Ok(_) => Ok(true),
        Err(error) => match error.downcast::<super::ViewPanicked>() {
            Ok(view_panicked) => Ok(view_panicked.panic_message != errors::DEX_CODE_NOT_FOUND),
            Err(error) => Err(error),
        },
    }
}

/// The code deployed to a dex, `None` for a dex id without any
pub fn dex_code(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
) -> color_eyre::eyre::Result<Option<Vec<u8>>> {
    let code = super::view_json::<Base64VecU8>(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_code",
        json!({ "dex_id": dex_id }),
    );
    match code {
        Ok(code) => Ok(Some(code.0)),
        Err(error)
            if error
                .downcast_ref::<super::ViewPanicked>()
                .is_some_and(|view_panicked| {
                    view_panicked.panic_message == errors::DEX_CODE_NOT_FOUND
                }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The swap code deployed to a dex, which its swaps run instead of its code, `None` for a dex
/// without one
pub fn dex_swap_code(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
) -> color_eyre::eyre::Result<Option<Vec<u8>>> {
    let swap_code = super::view_json::<Option<Base64VecU8>>(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_swap_code",
        json!({ "dex_id": dex_id }),
    )?;
    Ok(swap_code.map(|swap_code| swap_code.0))
}

/// Which code of a dex: its code, or its swap code
#[derive(Clone, Copy)]
pub enum DexCodeKind {
    Code,
    SwapCode,
}

/// The length of the translation of a dex's code or swap code that the engine stores, `None`
/// while it stores none. The engine has no view for it, so this reads it from the engine's state.
pub fn dex_code_translation_len(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
    kind: DexCodeKind,
) -> color_eyre::eyre::Result<Option<usize>> {
    // The engine keeps the translations of every dex's code and swap code under these
    // prefixes, keyed by the dex id
    let prefix: u8 = match kind {
        DexCodeKind::Code => 12,
        DexCodeKind::SwapCode => 16,
    };
    let key = [vec![prefix], near_sdk::borsh::to_vec(dex_id)?].concat();
    let state = engine_state_page(
        network_config,
        block_reference,
        key.clone(),
        None,
        NonZeroU32::MIN,
    )
    .wrap_err_with(|| format!("Couldn't read the translation of {dex_id}'s code"))?;
    Ok(state
        .values
        .into_iter()
        .find(|item| *item.key == key)
        .map(|item| item.value.len()))
}

/// Up to `limit` records of the engine's state under `prefix` that come after `after_key`
fn engine_state_page(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    prefix: Vec<u8>,
    after_key: Option<StoreKey>,
    limit: NonZeroU32,
) -> color_eyre::eyre::Result<ViewStateResult> {
    let response = network_config
        .json_rpc_client()
        .blocking_call(RpcQueryRequest {
            block_reference: block_reference.clone(),
            request: QueryRequest::ViewState {
                account_id: ENGINE_ACCOUNT_ID.to_owned(),
                prefix: StoreKey::from(prefix),
                after_key,
                limit: Some(limit),
                include_proof: false,
            },
        })
        .map_err(color_eyre::eyre::Report::new)
        .wrap_err_with(|| {
            format!(
                "Couldn't read the state of {ENGINE_ACCOUNT_ID} on network {} (RPC {})",
                network_config.network_name, network_config.rpc_url
            )
        })?;
    let QueryResponseKind::ViewState(state) = response.kind else {
        bail!(
            "RPC {} answered a state query with something other than state",
            network_config.rpc_url
        );
    };
    Ok(state)
}

/// A view method of a dex, with arguments and result as the dex encodes them
pub fn dex_view_bytes(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
    method_name: &str,
    args: Vec<u8>,
) -> color_eyre::eyre::Result<Vec<u8>> {
    let Base64VecU8(result) = super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "dex_view",
        json!({
            "dex_id": dex_id,
            "method": method_name,
            "args": Base64VecU8(args),
        }),
    )
    .map_err(|error| match error.downcast::<super::ViewPanicked>() {
        Ok(view_panicked) => super::view_panicked_report(view_panicked, Some(dex_id)),
        Err(error) => error,
    })?;
    Ok(result)
}

pub fn dex_view<ViewResult: near_sdk::borsh::BorshDeserialize>(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    dex_id: &DexId,
    method_name: &str,
    args: &impl near_sdk::borsh::BorshSerialize,
) -> color_eyre::eyre::Result<ViewResult> {
    let result = dex_view_bytes(
        network_config,
        block_reference,
        dex_id,
        method_name,
        near_sdk::borsh::to_vec(args)?,
    )?;
    near_sdk::borsh::from_slice(&result)
        .wrap_err_with(|| format!("Unexpected result of {method_name} on dex {dex_id}"))
}

pub struct OracleKey {
    pub public_key: near_crypto::PublicKeyHandle,
    pub gas_balance: NearToken,
    pub nonces: near_primitives::types::NonceIndex,
}

/// The account that takes the fees of an oracle, `None` for a key that isn't an oracle's
pub fn oracle_fee_receiver(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    oracle_key: &impl std::fmt::Display,
) -> color_eyre::eyre::Result<Option<AccountId>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "oracle_fee_receiver",
        json!({ "oracle_key": oracle_key.to_string() }),
    )
}

/// What an oracle takes for a request in each asset that it takes fees in
pub fn oracle_fees(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
    oracle_key: &impl std::fmt::Display,
) -> color_eyre::eyre::Result<BTreeMap<AssetId, TokenAmount>> {
    super::view_json(
        network_config,
        block_reference,
        &ENGINE_ACCOUNT_ID.to_owned(),
        "oracle_fees",
        json!({ "oracle_key": oracle_key.to_string() }),
    )
}

/// The gas keys of the engine that oracles respond with, which `create_oracle_key` added
pub fn oracle_keys(
    network_config: &NetworkConfig,
    block_reference: &BlockReference,
) -> color_eyre::eyre::Result<Vec<OracleKey>> {
    let mut oracle_keys = Vec::new();
    let mut after_key = None;
    loop {
        let response = network_config
            .json_rpc_client()
            .blocking_call(RpcQueryRequest {
                block_reference: block_reference.clone(),
                request: QueryRequest::ViewAccessKeyList {
                    account_id: ENGINE_ACCOUNT_ID.to_owned(),
                    after_key,
                    limit: None,
                },
            })
            .map_err(color_eyre::eyre::Report::new)
            .wrap_err_with(|| {
                format!(
                    "Couldn't list the keys of {ENGINE_ACCOUNT_ID} (RPC {})",
                    network_config.rpc_url
                )
            })?;
        let QueryResponseKind::AccessKeyList(access_keys) = response.kind else {
            bail!(
                "RPC {} answered the key list of {ENGINE_ACCOUNT_ID} with something other than keys",
                network_config.rpc_url
            );
        };
        oracle_keys.extend(access_keys.keys.into_iter().filter_map(|key| {
            match key.access_key.permission {
                AccessKeyPermissionView::GasKeyFunctionCall {
                    balance,
                    num_nonces,
                    method_names,
                    ..
                } if method_names.iter().any(|method| method == "oracle_respond") => {
                    Some(OracleKey {
                        public_key: key.public_key,
                        gas_balance: balance,
                        nonces: num_nonces,
                    })
                }
                _ => None,
            }
        }));
        match access_keys.last_key {
            Some(last_key) => after_key = Some(last_key),
            None => return Ok(oracle_keys),
        }
    }
}
