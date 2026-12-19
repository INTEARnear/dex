use color_eyre::eyre::eyre;
use intear_dex_common::AssetId;
use intear_dex_types::{ProtocolFeeRoute, StakingContract};
use near_cli_rs::commands::ActionContext;
use near_cli_rs::network_view_at_block::{
    ArgsForViewContext, OnAfterGettingBlockReferenceCallback,
};
use near_primitives::gas::Gas;
use near_primitives::types::AccountId;
use near_sdk::NearToken;
use serde_json::json;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

use crate::chain::asset_metadata::AssetMetadataCache;
use crate::chain::{engine, fungible_token};
use crate::deployment::ENGINE_ACCOUNT_ID;
use crate::display::{self, OutputFormat};
use crate::errors::PreflightError;
use crate::inputs::asset_ids::AssetIdArg;
use crate::inputs::protocol_fee_route::ProtocolFeeRouteArg;
use crate::outcome::{DexEvents, ExpectedOutcome};
use crate::planning::{self, FunctionCall, ONE_YOCTO_NEAR, Preflight, TransactionPlan};

const SET_STAKING_CONTRACT_GAS: Gas = Gas::from_teragas(10);
const SET_ROUTE_GAS: Gas = Gas::from_teragas(10);
/// The swaps run in this call, or once the oracle responds with the gas that the engine reserves
/// for each and what's left of this
const SWAP_GAS: Gas = Gas::from_teragas(300);
/// ft_transfer_call to the staking contract takes 50 Tgas, and its callback 10
const SEND_GAS: Gas = Gas::from_teragas(100);
/// The engine swaps protocol fees after an oracle request only if they're more than this many
/// times the oracle's fee
const MIN_SWAPPED_ORACLE_FEES: u128 = 10;

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = crate::GlobalContext)]
pub struct ProtocolFeesCommands {
    #[interactive_clap(subcommand)]
    action: ProtocolFeesAction,
}

#[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = crate::GlobalContext)]
#[strum_discriminants(derive(EnumMessage, EnumIter))]
/// What do you want to do with protocol fees?
pub enum ProtocolFeesAction {
    #[strum_discriminants(strum(
        message = "show                  - The staking contract, and the protocol fees in each asset with their routes"
    ))]
    /// The staking contract, and the protocol fees in each asset with their routes
    Show(Show),
    #[strum_discriminants(strum(
        message = "set-staking-contract  - Set where protocol fees are sent, swapped for its token"
    ))]
    /// Set where protocol fees are sent, swapped for its token
    SetStakingContract(SetStakingContract),
    #[strum_discriminants(strum(
        message = "set-route             - Set how protocol fees in an asset are swapped for the staking token, given as JSON"
    ))]
    /// Set how protocol fees in an asset are swapped for the staking token, given as JSON
    SetRoute(SetRoute),
    #[strum_discriminants(strum(
        message = "swap                  - Swap the protocol fees in an asset for the staking token, which anyone can do"
    ))]
    /// Swap the protocol fees in an asset for the staking token, which anyone can do
    Swap(SwapProtocolFees),
    #[strum_discriminants(strum(
        message = "send                  - Send the protocol fees in the staking token to the staking contract, which anyone can do"
    ))]
    /// Send the protocol fees in the staking token to the staking contract, which anyone can do
    Send(SendProtocolFees),
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = crate::GlobalContext)]
#[interactive_clap(output_context = ShowContext)]
pub struct Show {
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_view_at_block::NetworkViewAtBlockArgs,
}

#[derive(Clone)]
pub struct ShowContext(ArgsForViewContext);

impl ShowContext {
    pub fn from_previous_context(
        previous_context: crate::GlobalContext,
        _scope: &<Show as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let output_format = previous_context.output_format;
        let on_after_getting_block_reference_callback: OnAfterGettingBlockReferenceCallback =
            std::sync::Arc::new(move |network_config, block_reference| {
                let block_reference = engine::engine_view_block(network_config, block_reference)?;
                let staking_contract = engine::staking_contract(network_config, &block_reference)?;
                let balances = engine::protocol_fee_balances(network_config, &block_reference)?;
                let routes = engine::protocol_fee_routes(network_config, &block_reference)?;
                let metadata_cache =
                    AssetMetadataCache::new(network_config, block_reference.clone());
                match output_format {
                    OutputFormat::Table => {
                        print!(
                            "{}",
                            display::key_value_table(vec![(
                                "Staking contract",
                                match &staking_contract {
                                    Some(StakingContract {
                                        account_id,
                                        token_id,
                                    }) => format!("{account_id}, which takes {token_id}"),
                                    None => "none, so dexes take no protocol fees".to_string(),
                                },
                            )])
                        );
                        if balances.is_empty() {
                            return Ok(());
                        }
                        let mut table = display::table(&["Asset", "Protocol fees", "Route"]);
                        for (asset_id, balance) in &balances {
                            let metadata = metadata_cache.get(asset_id)?;
                            let route = match (routes.get(asset_id), &staking_contract) {
                                (Some(route), _) => route_label(route, &metadata_cache)?,
                                (None, Some(StakingContract { account_id, .. })) => {
                                    format!("sent to {account_id}")
                                }
                                (None, None) => {
                                    return Err(eyre!(
                                        "{ENGINE_ACCOUNT_ID} takes protocol fees in {asset_id} without a route or a staking contract"
                                    ));
                                }
                            };
                            table.add_row(prettytable::row![
                                display::asset_label(asset_id, metadata.as_ref()),
                                display::format_amount(balance.get(), metadata.as_ref()),
                                route,
                            ]);
                        }
                        print!("{table}");
                    }
                    OutputFormat::Json => {
                        let mut protocol_fees = Vec::new();
                        for (asset_id, balance) in &balances {
                            let metadata = metadata_cache.get(asset_id)?;
                            protocol_fees.push(json!({
                                "asset_id": asset_id,
                                "balance": display::amount_json(balance.get(), metadata.as_ref()),
                                "route": routes.get(asset_id),
                            }));
                        }
                        display::print_json(&json!({
                            "staking_contract": staking_contract,
                            "protocol_fees": protocol_fees,
                        }))?;
                    }
                }
                Ok(())
            });
        Ok(Self(ArgsForViewContext {
            config: previous_context.config,
            interacting_with_account_ids: vec![ENGINE_ACCOUNT_ID.to_owned()],
            on_after_getting_block_reference_callback,
        }))
    }
}

impl From<ShowContext> for ArgsForViewContext {
    fn from(item: ShowContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = crate::GlobalContext)]
#[interactive_clap(output_context = SetStakingContractContext)]
pub struct SetStakingContract {
    #[interactive_clap(skip_default_input_arg)]
    /// The contract that protocol fees are sent to
    staking_contract_id: near_cli_rs::types::account_id::AccountId,
    #[interactive_clap(skip_default_input_arg)]
    /// The token that the contract stakes, which protocol fees are swapped for
    token_id: near_cli_rs::types::account_id::AccountId,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SetStakingContract {
    fn input_staking_contract_id(
        context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<near_cli_rs::types::account_id::AccountId>> {
        near_cli_rs::common::input_non_signer_account_id_from_used_account_list(
            &context.config.credentials_home_dir,
            "Which contract are protocol fees sent to?",
        )
    }

    fn input_token_id(
        context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<near_cli_rs::types::account_id::AccountId>> {
        near_cli_rs::common::input_non_signer_account_id_from_used_account_list(
            &context.config.credentials_home_dir,
            "Which token does it stake?",
        )
    }
}

#[derive(Clone)]
pub struct SetStakingContractContext(ActionContext);

impl SetStakingContractContext {
    pub fn from_previous_context(
        previous_context: crate::GlobalContext,
        scope: &<SetStakingContract as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let new_staking_contract = StakingContract {
            account_id: scope.staking_contract_id.clone().into(),
            token_id: scope.token_id.clone().into(),
        };
        Ok(Self(planning::write_action_context(
            &previous_context,
            ENGINE_ACCOUNT_ID.to_owned(),
            move |preflight| {
                let StakingContract {
                    account_id: staking_contract_id,
                    token_id,
                } = &new_staking_contract;
                preflight.ensure_account_exists(staking_contract_id)?;
                preflight.ensure_account_exists(token_id)?;
                match engine::staking_contract(
                    &preflight.network_config,
                    &preflight.block_reference,
                )? {
                    Some(current) if current.token_id != *token_id => {
                        return Err(PreflightError::StakingTokenChange {
                            current_token_id: current.token_id,
                        }
                        .into_report());
                    }
                    Some(current) if current == new_staking_contract => {
                        return Err(PreflightError::StakingContractUnchanged {
                            staking_contract_id: current.account_id,
                        }
                        .into_report());
                    }
                    Some(_) | None => {}
                }
                if !fungible_token::is_registered(
                    &preflight.network_config,
                    &preflight.block_reference,
                    token_id,
                    staking_contract_id,
                )? {
                    return Err(PreflightError::NotRegisteredWithToken {
                        account_id: staking_contract_id.clone(),
                        token_id: token_id.clone(),
                    }
                    .into_report());
                }
                Ok(TransactionPlan {
                    receiver_id: ENGINE_ACCOUNT_ID.to_owned(),
                    steps: vec![
                        format!(
                            "Send protocol fees to {staking_contract_id} from now on, swapped for {token_id}"
                        ),
                        format!("Dexes take protocol fees in {token_id} from now on"),
                    ],
                    deploy_code: None,
                    function_calls: vec![FunctionCall {
                        method_name: "set_staking_contract",
                        args: json!({ "staking_contract": new_staking_contract }).into(),
                        deposit: ONE_YOCTO_NEAR,
                        gas: SET_STAKING_CONTRACT_GAS,
                    }],
                    expected_outcome: ExpectedOutcome {
                        action_name: "staking contract change",
                        success_message: format!(
                            "{ENGINE_ACCOUNT_ID} now sends protocol fees to {staking_contract_id}"
                        ),
                        transfer_call: None,
                        dex_id: None,
                        dex_events: DexEvents::NotRead,
                        deployment: None,
                    },
                })
            },
        )))
    }
}

impl From<SetStakingContractContext> for ActionContext {
    fn from(item: SetStakingContractContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = crate::GlobalContext)]
#[interactive_clap(output_context = SetRouteContext)]
pub struct SetRoute {
    #[interactive_clap(skip_default_input_arg)]
    /// The asset whose protocol fees the route swaps: near, nep141:<token contract>, …
    asset: AssetIdArg,
    #[interactive_clap(skip_default_input_arg)]
    /// The route as JSON: {"oracle_request": …, "swaps": [{"dex_id": …, "message": …, "asset_out": …}]}
    route: ProtocolFeeRouteArg,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SetRoute {
    fn input_asset(
        _context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<AssetIdArg>> {
        crate::inputs::prompt("Which asset? e.g. near or nep141:usdt.tether-token.near")
    }

    fn input_route(
        _context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<ProtocolFeeRouteArg>> {
        crate::inputs::prompt(
            r#"Which route, as JSON? {"oracle_request": …, "swaps": [{"dex_id": …, "message": …, "asset_out": …}]}"#,
        )
    }
}

#[derive(Clone)]
pub struct SetRouteContext(ActionContext);

impl SetRouteContext {
    pub fn from_previous_context(
        previous_context: crate::GlobalContext,
        scope: &<SetRoute as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let AssetIdArg(asset_id) = scope.asset.clone();
        let ProtocolFeeRouteArg(route) = scope.route.clone();
        Ok(Self(planning::write_action_context(
            &previous_context,
            ENGINE_ACCOUNT_ID.to_owned(),
            move |preflight| {
                let token_id = staking_token_id(preflight)?;
                let staking_token = AssetId::Nep141(token_id.clone());
                if asset_id == staking_token {
                    return Err(PreflightError::RouteOfStakingToken { token_id }.into_report());
                }
                let route_end = route.swaps.last().map(|swap| &swap.asset_out);
                if route_end != Some(&staking_token) {
                    return Err(PreflightError::RouteNotToStakingToken {
                        route_end: route_end.map_or("no swap".to_string(), AssetId::to_string),
                        token_id,
                    }
                    .into_report());
                }
                for swap in &route.swaps {
                    preflight.ensure_dex_exists(&swap.dex_id)?;
                }
                let metadata_cache = AssetMetadataCache::new(
                    &preflight.network_config,
                    preflight.block_reference.clone(),
                );
                let metadata = metadata_cache.get(&asset_id)?;
                let asset_label = display::asset_label(&asset_id, metadata.as_ref());
                if let Some(oracle_request) = &route.oracle_request {
                    preflight.ensure_dex_exists(&oracle_request.dex_id)?;
                    oracle_fee_in(
                        preflight,
                        &oracle_request.oracle_key,
                        &asset_id,
                        &asset_label,
                    )?;
                }
                let current_routes = engine::protocol_fee_routes(
                    &preflight.network_config,
                    &preflight.block_reference,
                )?;
                let route_label = route_label(&route, &metadata_cache)?;
                let mut steps = vec![format!(
                    "Swap protocol fees in {asset_label} from now on with {route_label}"
                )];
                if !current_routes.contains_key(&asset_id) {
                    steps.push(format!(
                        "Dexes take protocol fees in {asset_label} from now on"
                    ));
                }
                Ok(TransactionPlan {
                    receiver_id: ENGINE_ACCOUNT_ID.to_owned(),
                    steps,
                    deploy_code: None,
                    function_calls: vec![FunctionCall {
                        method_name: "set_protocol_fee_route",
                        args: json!({ "asset_id": asset_id, "route": route }).into(),
                        deposit: ONE_YOCTO_NEAR,
                        gas: SET_ROUTE_GAS,
                    }],
                    expected_outcome: ExpectedOutcome {
                        action_name: "protocol fee route change",
                        success_message: format!(
                            "{ENGINE_ACCOUNT_ID} now swaps protocol fees in {asset_label} with {route_label}"
                        ),
                        transfer_call: None,
                        dex_id: None,
                        dex_events: DexEvents::NotRead,
                        deployment: None,
                    },
                })
            },
        )))
    }
}

impl From<SetRouteContext> for ActionContext {
    fn from(item: SetRouteContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = crate::GlobalContext)]
#[interactive_clap(output_context = SwapProtocolFeesContext)]
pub struct SwapProtocolFees {
    #[interactive_clap(skip_default_input_arg)]
    /// Which account pays the gas?
    signer_account_id: near_cli_rs::types::account_id::AccountId,
    #[interactive_clap(skip_default_input_arg)]
    /// The asset whose protocol fees are swapped: near, nep141:<token contract>, …
    asset: AssetIdArg,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SwapProtocolFees {
    fn input_signer_account_id(
        context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<near_cli_rs::types::account_id::AccountId>> {
        near_cli_rs::common::input_signer_account_id_from_used_account_list(
            &context.config.credentials_home_dir,
            "Which account pays the gas?",
        )
    }

    fn input_asset(
        _context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<AssetIdArg>> {
        crate::inputs::prompt("Which asset? e.g. near or nep141:usdt.tether-token.near")
    }
}

#[derive(Clone)]
pub struct SwapProtocolFeesContext(ActionContext);

impl SwapProtocolFeesContext {
    pub fn from_previous_context(
        previous_context: crate::GlobalContext,
        scope: &<SwapProtocolFees as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let AssetIdArg(asset_id) = scope.asset.clone();
        Ok(Self(planning::write_action_context(
            &previous_context,
            scope.signer_account_id.clone().into(),
            move |preflight| {
                preflight.ensure_engine_not_paused()?;
                let token_id = staking_token_id(preflight)?;
                let metadata_cache = AssetMetadataCache::new(
                    &preflight.network_config,
                    preflight.block_reference.clone(),
                );
                let metadata = metadata_cache.get(&asset_id)?;
                let asset_label = display::asset_label(&asset_id, metadata.as_ref());
                let Some(route) = engine::protocol_fee_routes(
                    &preflight.network_config,
                    &preflight.block_reference,
                )?
                .remove(&asset_id) else {
                    return Err(PreflightError::NoProtocolFeeRoute { asset_label }.into_report());
                };
                let balance = protocol_fee_balance(preflight, &asset_id, &asset_label)?;
                let route_label = route_label(&route, &metadata_cache)?;
                let mut steps = Vec::new();
                let swapped = match &route.oracle_request {
                    Some(oracle_request) => {
                        let oracle_fee = oracle_fee_in(
                            preflight,
                            &oracle_request.oracle_key,
                            &asset_id,
                            &asset_label,
                        )?;
                        let swapped = balance
                            .checked_sub(oracle_fee)
                            .filter(|swapped| {
                                oracle_fee
                                    .checked_mul(MIN_SWAPPED_ORACLE_FEES)
                                    .is_some_and(|min_swapped| min_swapped < *swapped)
                            })
                            .ok_or_else(|| {
                                PreflightError::ProtocolFeesBelowOracleFee {
                                    available: display::format_amount(balance, metadata.as_ref()),
                                    oracle_fee: display::format_amount(
                                        oracle_fee,
                                        metadata.as_ref(),
                                    ),
                                }
                                .into_report()
                            })?;
                        steps.push(format!(
                            "Pay the oracle {} its fee of {} from the protocol fees if the swaps run",
                            oracle_request.oracle_key,
                            display::format_amount(oracle_fee, metadata.as_ref())
                        ));
                        swapped
                    }
                    None => balance,
                };
                let swapped_label = display::format_amount(swapped, metadata.as_ref());
                steps.push(format!(
                    "Swap {swapped_label} of protocol fees with {route_label}, and keep the {token_id} it's swapped for in the protocol fees"
                ));
                if route.oracle_request.is_some() {
                    steps.push(
                        "The swaps run once the oracle responds, and if it doesn't respond in time or they fail, its fee and what would be swapped go back to the protocol fees"
                            .to_string(),
                    );
                }
                Ok(TransactionPlan {
                    receiver_id: ENGINE_ACCOUNT_ID.to_owned(),
                    steps,
                    deploy_code: None,
                    function_calls: vec![FunctionCall {
                        method_name: "swap_protocol_fees",
                        args: json!({ "asset_id": asset_id }).into(),
                        deposit: NearToken::from_yoctonear(0),
                        gas: SWAP_GAS,
                    }],
                    expected_outcome: ExpectedOutcome {
                        action_name: "protocol fee swap",
                        success_message: format!(
                            "Swapped {swapped_label} of protocol fees for {token_id}"
                        ),
                        transfer_call: None,
                        dex_id: None,
                        dex_events: DexEvents::NotRead,
                        deployment: None,
                    },
                })
            },
        )))
    }
}

impl From<SwapProtocolFeesContext> for ActionContext {
    fn from(item: SwapProtocolFeesContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = crate::GlobalContext)]
#[interactive_clap(output_context = SendProtocolFeesContext)]
pub struct SendProtocolFees {
    #[interactive_clap(skip_default_input_arg)]
    /// Which account pays the gas?
    signer_account_id: near_cli_rs::types::account_id::AccountId,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SendProtocolFees {
    fn input_signer_account_id(
        context: &crate::GlobalContext,
    ) -> color_eyre::eyre::Result<Option<near_cli_rs::types::account_id::AccountId>> {
        near_cli_rs::common::input_signer_account_id_from_used_account_list(
            &context.config.credentials_home_dir,
            "Which account pays the gas?",
        )
    }
}

#[derive(Clone)]
pub struct SendProtocolFeesContext(ActionContext);

impl SendProtocolFeesContext {
    pub fn from_previous_context(
        previous_context: crate::GlobalContext,
        scope: &<SendProtocolFees as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        Ok(Self(planning::write_action_context(
            &previous_context,
            scope.signer_account_id.clone().into(),
            move |preflight| {
                preflight.ensure_engine_not_paused()?;
                let Some(StakingContract {
                    account_id: staking_contract_id,
                    token_id,
                }) = engine::staking_contract(
                    &preflight.network_config,
                    &preflight.block_reference,
                )?
                else {
                    return Err(PreflightError::NoStakingContract.into_report());
                };
                let staking_token = AssetId::Nep141(token_id.clone());
                let metadata = AssetMetadataCache::new(
                    &preflight.network_config,
                    preflight.block_reference.clone(),
                )
                .get(&staking_token)?;
                let asset_label = display::asset_label(&staking_token, metadata.as_ref());
                let balance = protocol_fee_balance(preflight, &staking_token, &asset_label)?;
                let balance_label = display::format_amount(balance, metadata.as_ref());
                Ok(TransactionPlan {
                    receiver_id: ENGINE_ACCOUNT_ID.to_owned(),
                    steps: vec![
                        format!(
                            "Send {balance_label} of protocol fees to {staking_contract_id} with ft_transfer_call on {token_id}"
                        ),
                        format!(
                            "What {staking_contract_id} doesn't take goes back to the protocol fees"
                        ),
                    ],
                    deploy_code: None,
                    function_calls: vec![FunctionCall {
                        method_name: "send_protocol_fees",
                        args: json!({}).into(),
                        deposit: NearToken::from_yoctonear(0),
                        gas: SEND_GAS,
                    }],
                    expected_outcome: ExpectedOutcome {
                        action_name: "protocol fee transfer",
                        success_message: format!(
                            "Sent {balance_label} of protocol fees to {staking_contract_id}"
                        ),
                        transfer_call: None,
                        dex_id: None,
                        dex_events: DexEvents::NotRead,
                        deployment: None,
                    },
                })
            },
        )))
    }
}

impl From<SendProtocolFeesContext> for ActionContext {
    fn from(item: SendProtocolFeesContext) -> Self {
        item.0
    }
}

/// The token that the staking contract stakes, which routes end in
fn staking_token_id(preflight: &Preflight) -> color_eyre::eyre::Result<AccountId> {
    engine::staking_contract(&preflight.network_config, &preflight.block_reference)?
        .map(|staking_contract| staking_contract.token_id)
        .ok_or_else(|| PreflightError::NoStakingContract.into_report())
}

/// The protocol fees in `asset_id`, which have to be more than nothing
fn protocol_fee_balance(
    preflight: &Preflight,
    asset_id: &AssetId,
    asset_label: &str,
) -> color_eyre::eyre::Result<u128> {
    engine::protocol_fee_balances(&preflight.network_config, &preflight.block_reference)?
        .get(asset_id)
        .map(|balance| balance.get())
        .filter(|balance| *balance > 0)
        .ok_or_else(|| {
            PreflightError::NoProtocolFees {
                asset_label: asset_label.to_string(),
            }
            .into_report()
        })
}

/// What the oracle takes for a request in `asset_id`, which routes of protocol fees in it pay it in
fn oracle_fee_in(
    preflight: &Preflight,
    oracle_key: &impl std::fmt::Display,
    asset_id: &AssetId,
    asset_label: &str,
) -> color_eyre::eyre::Result<u128> {
    engine::oracle_fees(
        &preflight.network_config,
        &preflight.block_reference,
        oracle_key,
    )?
    .get(asset_id)
    .map(|fee| fee.get())
    .ok_or_else(|| {
        PreflightError::OracleFeeNotInAsset {
            oracle_key: oracle_key.to_string(),
            asset_label: asset_label.to_string(),
        }
        .into_report()
    })
}

/// The oracle request and the swaps of a route, e.g. "an oracle request to ed25519:… for
/// slimedragon.near/amp, then slimedragon.near/amp to NEAR, then slimedragon.near/xyk to INTEL"
fn route_label(
    route: &ProtocolFeeRoute,
    metadata_cache: &AssetMetadataCache,
) -> color_eyre::eyre::Result<String> {
    let mut parts = Vec::new();
    if let Some(oracle_request) = &route.oracle_request {
        parts.push(format!(
            "an oracle request to {} for {}",
            oracle_request.oracle_key, oracle_request.dex_id
        ));
    }
    for swap in &route.swaps {
        let metadata = metadata_cache.get(&swap.asset_out)?;
        parts.push(format!(
            "{} to {}",
            swap.dex_id,
            display::asset_label(&swap.asset_out, metadata.as_ref())
        ));
    }
    Ok(parts.join(", then "))
}
