use std::collections::HashMap;

use intear_dex_common::{
    AssetId, AssetWithdrawRequest, AssetWithdrawalType, DexCallRequest, DexCallResponse, DexId,
    FeeDiscountFraction, SwapRequest, SwapRequestAmount, SwapResponse, TokenAmount, expect,
};
use intear_dex_types::{
    AccountOrDexId, DexEventData, DirectWithdrawAmount, Operation, QuoteImprovementFee,
    ReferralFees, SwapAdvancedMode, SwapOperationAmount, SwapOption, WithdrawAmount,
};
use near_contract_standards::{
    fungible_token::core::ext_ft_core, non_fungible_token::core::ext_nft_core,
};
use near_sdk::{
    AccountId, Gas, NearToken, Promise, PromiseError, PromiseOrValue,
    json_types::{Base64VecU8, U128},
    near,
    store::{IterableMap, key::Identity},
};
use wasmi::{Func, Linker, Module, Store};

use crate::{
    CallType, DexEngine, DexEngineExt, IntearDexEvent, OracleResponse, PendingStorageUpdates,
    RunnerData, call_events::CallEvents,
};

pub enum TradeAccount<'a> {
    User(AccountId),
    Sandboxed {
        assets: &'a mut HashMap<AssetId, TokenAmount>,
        trader: intear_dex_common::Caller,
    },
}

/// What a dex did in a run of one of its functions
struct DexRun {
    response: Option<Vec<u8>>,
    dex_events: Vec<DexEventData>,
    pending_storage_updates: PendingStorageUpdates,
}

/// A swap that a dex ran without writing or logging anything, which can be made real
pub(crate) struct SimulatedSwap {
    dex_id: DexId,
    request: SwapRequest,
    response: SwapResponse,
    referral_fees_paid: Vec<(AccountId, TokenAmount)>,
    quote_improvement_fee_paid: Option<(AccountId, TokenAmount)>,
    pending_storage_updates: PendingStorageUpdates,
    dex_events: Vec<DexEventData>,
}

impl SimulatedSwap {
    pub(crate) fn total_amount_in(&self) -> TokenAmount {
        amount_in_with_fees(self.response.amount_in, &self.referral_fees_paid)
    }

    pub(crate) fn total_amount_in_with_improvement_fee(&self) -> TokenAmount {
        match (&self.quote_improvement_fee_paid, self.request.amount) {
            (Some((_, fee)), SwapRequestAmount::ExactOut(_)) => {
                self.total_amount_in().checked_add(*fee).expect("Overflow")
            }
            _ => self.total_amount_in(),
        }
    }

    pub(crate) fn amount_out_without_improvement_fee(&self) -> TokenAmount {
        match (&self.quote_improvement_fee_paid, self.request.amount) {
            (Some((_, fee)), SwapRequestAmount::ExactIn(_)) => self
                .response
                .amount_out
                .checked_sub(*fee)
                .expect("Quote improvement fee exceeds the amount out"),
            _ => self.response.amount_out,
        }
    }

    /// Why the swap doesn't meet `constraint`, if it doesn't
    fn constraint_violation_message(
        &self,
        constraint: Option<TokenAmount>,
    ) -> Option<&'static str> {
        let constraint = constraint?;
        match self.request.amount {
            SwapRequestAmount::ExactIn(_)
                if self.amount_out_without_improvement_fee() < constraint =>
            {
                Some("Output amount is less than constraint")
            }
            SwapRequestAmount::ExactOut(_)
                if self.total_amount_in_with_improvement_fee() > constraint =>
            {
                Some("Input amount is greater than constraint")
            }
            _ => None,
        }
    }
}

impl TradeAccount<'_> {
    fn caller(&self) -> intear_dex_common::Caller {
        match self {
            TradeAccount::User(account) => intear_dex_common::Caller::Direct(account.clone()),
            TradeAccount::Sandboxed { trader, .. } => trader.clone(),
        }
    }
}

impl DexEngine {
    /// Core WASM execution logic shared between swap, dex_call, and dex_view methods.
    /// Returns what the dex did, or why it failed.
    fn run_wasm_function<'a>(
        module: &Module,
        dex_id: &DexId,
        call_type: CallType<'a>,
        request: Vec<u8>,
        method: &str,
        dex_storage_balances: &'a crate::storage_management::StorageBalances<DexId>,
        referrer: Option<AccountId>,
        oracle_response: Option<&'a OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
        protocol_fee_balances: &'a IterableMap<AssetId, TokenAmount, Identity>,
    ) -> Result<DexRun, String> {
        let engine = module.engine();
        let storage_usage_before = near_sdk::env::storage_usage();
        let mut store = Store::new(
            engine,
            RunnerData {
                request,
                response: None,
                registers: HashMap::new(),
                call_type,
                dex_id: dex_id.clone(),
                dex_storage_balances,
                dex_storage_usage_before_transaction: storage_usage_before,
                referrer,
                dex_events: Vec::new(),
                oracle_response,
                fee_discount,
                protocol_fee_balances,
            },
        );
        let mut linker = Linker::new(engine);

        crate::impl_supported_host_functions!(linker);

        let instance = linker
            .instantiate_and_start(&mut store, module)
            .map_err(|err| format!("Failed to instantiate module: {err}"))?;
        let func: Func = instance
            .get_func(&mut store, method)
            .ok_or_else(|| format!("Failed to get function '{method}'"))?;
        func.call(&mut store, &[], &mut [])
            .map_err(|err| format!("Failed to call function '{method}': {err}"))?;
        let runner_data = store.into_data();
        Ok(DexRun {
            response: runner_data.response,
            dex_events: runner_data.dex_events,
            pending_storage_updates: match runner_data.call_type {
                CallType::Trade {
                    pending_storage_updates,
                    ..
                } => pending_storage_updates,
                _ => HashMap::new(),
            },
        })
    }

    pub(crate) fn internal_swap_simple(
        &mut self,
        events: &mut CallEvents,
        dex_id: DexId,
        message: Base64VecU8,
        asset_in: AssetId,
        asset_out: AssetId,
        amount: SwapRequestAmount,
        trader: TradeAccount,
        referrer: Option<AccountId>,
        referral_fees: ReferralFees,
        constraint: Option<TokenAmount>,
        quote_improvement_fee: Option<QuoteImprovementFee>,
        oracle_response: Option<&OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
    ) -> (TokenAmount, TokenAmount) {
        let module = self.translated_dex_codes.get_for_swaps(&dex_id);
        let swap = self
            .internal_simulate_swap_simple(
                dex_id,
                &module,
                message,
                trader.caller(),
                asset_in,
                asset_out,
                amount,
                referrer.clone(),
                referral_fees,
                quote_improvement_fee,
                oracle_response,
                fee_discount,
            )
            .unwrap_or_else(|err| panic!("{err}"));
        self.internal_commit_swap(events, swap, trader, referrer, constraint)
    }

    /// Writes what a simulated swap did, moves the assets and logs the swap
    fn internal_commit_swap(
        &mut self,
        events: &mut CallEvents,
        swap: SimulatedSwap,
        trader: TradeAccount,
        referrer: Option<AccountId>,
        constraint: Option<TokenAmount>,
    ) -> (TokenAmount, TokenAmount) {
        if let Some(violation_message) = swap.constraint_violation_message(constraint) {
            panic!("{violation_message}");
        }
        let total_amount_in = swap.total_amount_in_with_improvement_fee();
        let amount_out = swap.amount_out_without_improvement_fee();
        let SimulatedSwap {
            dex_id,
            request: swap_request,
            response,
            referral_fees_paid,
            quote_improvement_fee_paid,
            pending_storage_updates,
            dex_events,
        } = swap;
        let storage_usage_before = near_sdk::env::storage_usage();
        for (key, value) in pending_storage_updates {
            let key = (dex_id.clone(), key);
            if self.dex_storage.get(&key) == value.as_ref() {
                continue;
            }
            match value {
                Some(value) => self.dex_storage.insert(key, value),
                None => self.dex_storage.remove(&key),
            };
        }
        self.dex_storage.flush();
        let storage_usage_after = near_sdk::env::storage_usage();
        self.dex_storage_balances
            .charge(&dex_id, storage_usage_before, storage_usage_after);
        events.extend_dex_events(dex_events);

        let (quote_improvement_fee_of_input, quote_improvement_fee_of_output) =
            match swap_request.amount {
                SwapRequestAmount::ExactIn(_) => (None, quote_improvement_fee_paid.as_ref()),
                SwapRequestAmount::ExactOut(_) => (quote_improvement_fee_paid.as_ref(), None),
            };
        let dex_trader = trader.caller();
        match trader {
            TradeAccount::User(user_trader) => {
                // asset in
                self.internal_transfer_asset(
                    events,
                    AccountOrDexId::Account(user_trader.clone()),
                    AccountOrDexId::Dex(dex_id.clone()),
                    swap_request.asset_in.clone(),
                    response.amount_in,
                );
                for (receiver_id, fee) in referral_fees_paid
                    .iter()
                    .chain(quote_improvement_fee_of_input)
                {
                    self.internal_transfer_asset(
                        events,
                        AccountOrDexId::Account(user_trader.clone()),
                        AccountOrDexId::Account(receiver_id.clone()),
                        swap_request.asset_in.clone(),
                        *fee,
                    );
                }
                // asset out
                self.internal_transfer_asset(
                    events,
                    AccountOrDexId::Dex(dex_id.clone()),
                    AccountOrDexId::Account(user_trader.clone()),
                    swap_request.asset_out.clone(),
                    amount_out,
                );
                if let Some((receiver_id, fee)) = quote_improvement_fee_of_output {
                    self.internal_transfer_asset(
                        events,
                        AccountOrDexId::Dex(dex_id.clone()),
                        AccountOrDexId::Account(receiver_id.clone()),
                        swap_request.asset_out.clone(),
                        *fee,
                    );
                }
            }
            TradeAccount::Sandboxed { assets, .. } => {
                // asset in
                let anon_swap_balance_in = assets
                    .get_mut(&swap_request.asset_in)
                    .expect("Asset in not found in anonymous assets");
                *anon_swap_balance_in = anon_swap_balance_in
                    .checked_sub(total_amount_in)
                    .expect("Not enough input balance in anonymous assets");
                self.internal_increase_assets(
                    events,
                    AccountOrDexId::Dex(dex_id.clone()),
                    swap_request.asset_in.clone(),
                    response.amount_in,
                );
                for (receiver_id, fee) in referral_fees_paid
                    .iter()
                    .chain(quote_improvement_fee_of_input)
                {
                    // already decreased sandboxed balance by subtracting total_amount_in
                    self.internal_increase_assets(
                        events,
                        AccountOrDexId::Account(receiver_id.clone()),
                        swap_request.asset_in.clone(),
                        *fee,
                    );
                }
                // asset out
                self.internal_decrease_assets(
                    events,
                    AccountOrDexId::Dex(dex_id.clone()),
                    swap_request.asset_out.clone(),
                    response.amount_out,
                );
                if let Some((receiver_id, fee)) = quote_improvement_fee_of_output {
                    self.internal_increase_assets(
                        events,
                        AccountOrDexId::Account(receiver_id.clone()),
                        swap_request.asset_out.clone(),
                        *fee,
                    );
                }
                let anon_swap_balance_out =
                    assets.entry(swap_request.asset_out.clone()).or_default();
                *anon_swap_balance_out = anon_swap_balance_out
                    .checked_add(amount_out)
                    .expect("Balance overflow");
            }
        }
        self.internal_collect_protocol_fees(events, &dex_id, response.protocol_fees);
        IntearDexEvent::Swap {
            dex_id: dex_id.clone(),
            request: swap_request,
            amount_in: response.amount_in,
            amount_out: response.amount_out,
            trader: dex_trader.alleged_account_id().clone(),
            referrer,
            referral_fees_paid,
            quote_improvement_fee_paid,
        }
        .emit();

        (total_amount_in, amount_out)
    }

    /// Simulates the swap on the options and makes the simulation that `mode` picks real
    pub(crate) fn internal_swap_advanced(
        &mut self,
        events: &mut CallEvents,
        options: Vec<SwapOption>,
        mode: SwapAdvancedMode,
        asset_in: AssetId,
        asset_out: AssetId,
        amount: SwapRequestAmount,
        trader: TradeAccount,
        referrer: Option<AccountId>,
        referral_fees: ReferralFees,
        constraint: Option<TokenAmount>,
        quote_improvement_fee: Option<QuoteImprovementFee>,
        oracle_response: Option<&OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
    ) -> (TokenAmount, TokenAmount) {
        expect!(!options.is_empty(), "At least one swap option is required");
        let mut best: Option<SimulatedSwap> = None;
        for option in options {
            let module = self.translated_dex_codes.get_for_swaps(&option.dex_id);
            let simulation = self.internal_simulate_swap_simple(
                option.dex_id.clone(),
                &module,
                option.message,
                trader.caller(),
                asset_in.clone(),
                asset_out.clone(),
                amount,
                referrer.clone(),
                referral_fees.clone(),
                quote_improvement_fee.clone(),
                oracle_response,
                fee_discount,
            );
            let simulation = match simulation {
                Ok(simulation) => simulation,
                Err(err) => {
                    near_sdk::env::log_str(&format!(
                        "Skipping swap option on {}: {err}",
                        option.dex_id
                    ));
                    continue;
                }
            };
            if mode == SwapAdvancedMode::FallbackQueue {
                if let Some(violation) = simulation.constraint_violation_message(constraint) {
                    near_sdk::env::log_str(&format!(
                        "Skipping swap option on {}: {violation}",
                        option.dex_id
                    ));
                    continue;
                }
                return self.internal_commit_swap(events, simulation, trader, referrer, constraint);
            }
            let is_better = match (&best, amount) {
                (None, _) => true,
                (Some(best), SwapRequestAmount::ExactIn(_)) => {
                    simulation.response.amount_out > best.response.amount_out
                }
                (Some(best), SwapRequestAmount::ExactOut(_)) => {
                    simulation.total_amount_in() < best.total_amount_in()
                }
            };
            if is_better {
                best = Some(simulation);
            }
        }
        let Some(best) = best else {
            panic!("All swap options failed");
        };

        self.internal_commit_swap(events, best, trader, referrer, constraint)
    }

    /// The exact amount of a swap operation, which can depend on the previous swap or the balance
    fn swap_request_amount(
        &self,
        amount: SwapOperationAmount,
        asset_in: &AssetId,
        last_output: &Option<(AssetId, TokenAmount)>,
        anon_swap_available_assets: Option<&HashMap<AssetId, TokenAmount>>,
        by: &AccountId,
    ) -> SwapRequestAmount {
        match amount {
            SwapOperationAmount::Amount(amount) => amount,
            SwapOperationAmount::OutputOfLastIn => match last_output {
                Some((last_asset_out, amount)) => {
                    if last_asset_out == asset_in {
                        SwapRequestAmount::ExactIn(*amount)
                    } else {
                        panic!(
                            "Amount can only be omitted if the last swap asset out matches the current asset in"
                        );
                    }
                }
                None => panic!("Amount is required for the first swap operation"),
            },
            SwapOperationAmount::EntireBalanceIn => {
                SwapRequestAmount::ExactIn(match anon_swap_available_assets {
                    Some(assets) => *assets
                        .get(asset_in)
                        .expect("Asset in not found in anonymous assets"),
                    None => self
                        .asset_balance_of(AccountOrDexId::Account(by.clone()), asset_in.clone())
                        .unwrap_or_default(),
                })
            }
        }
    }

    /// The referral fees of the referrers who registered `asset_in`, as only they can be paid
    fn payable_referral_fees(
        &self,
        referral_fees: ReferralFees,
        asset_in: &AssetId,
    ) -> ReferralFees {
        referral_fees.assert_valid();
        ReferralFees(
            referral_fees
                .0
                .into_iter()
                .filter(|(referrer_id, _)| {
                    self.asset_is_registered(
                        AccountOrDexId::Account(referrer_id.clone()),
                        asset_in.clone(),
                    )
                })
                .collect(),
        )
    }

    pub(crate) fn internal_dex_call(
        &mut self,
        events: &mut CallEvents,
        dex_id: DexId,
        method: String,
        args: Base64VecU8,
        attached_assets: HashMap<AssetId, TokenAmount>,
        trader: intear_dex_common::Caller,
        anon_swap_available_assets: Option<&mut HashMap<AssetId, TokenAmount>>,
        referrer: Option<AccountId>,
        oracle_response: Option<&OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
    ) -> Base64VecU8 {
        expect!(
            method != "swap",
            "Method name 'swap' is reserved for the swap operation"
        );

        if anon_swap_available_assets.is_none() {
            for (asset_id, amount) in attached_assets.clone() {
                self.assert_has_enough(
                    AccountOrDexId::Account(trader.alleged_account_id().clone()),
                    asset_id.clone(),
                    amount,
                );
            }
        }

        let module = self.translated_dex_codes.get(&dex_id);
        let storage_usage_before = near_sdk::env::storage_usage();
        let request = DexCallRequest {
            args: args.0,
            attached_assets,
        };
        let dex_run = Self::run_wasm_function(
            &module,
            &dex_id,
            CallType::Call {
                dex_storage_mut: &mut self.dex_storage,
                caller: trader.clone(),
            },
            near_sdk::borsh::to_vec(&request).expect("Failed to serialize request"),
            &method,
            &self.dex_storage_balances,
            referrer,
            oracle_response,
            fee_discount,
            &self.protocol_fee_balances,
        )
        .unwrap_or_else(|err| panic!("Running wasm failed: {err}"));
        events.extend_dex_events(dex_run.dex_events);

        let response: DexCallResponse = match dex_run.response {
            Some(response) => near_sdk::borsh::from_slice(&response)
                .expect("Failed to deserialize dex call response"),
            None => Default::default(),
        };
        if let Some(anon_swap_available_assets) = anon_swap_available_assets {
            for (asset_id, amount) in request.attached_assets {
                anon_swap_available_assets
                    .entry(asset_id.clone())
                    .and_modify(|b| {
                        *b = b.checked_sub(amount).unwrap_or_else(|| {
                            panic!("Not enough balance for attached deposit of {asset_id}")
                        });
                    })
                    .or_insert_with(|| {
                        panic!("Asset {asset_id} was not attached, while specified that it was attached")
                    });
                self.internal_increase_assets(
                    events,
                    AccountOrDexId::Dex(dex_id.clone()),
                    asset_id,
                    amount,
                );
            }
        } else {
            for (asset_id, amount) in request.attached_assets {
                self.internal_transfer_asset(
                    events,
                    AccountOrDexId::Account(trader.alleged_account_id().clone()),
                    AccountOrDexId::Dex(dex_id.clone()),
                    asset_id.clone(),
                    amount,
                );
            }
        }

        for AssetWithdrawRequest {
            asset_id,
            amount,
            withdrawal_type,
        } in response.asset_withdraw_requests
        {
            match withdrawal_type {
                AssetWithdrawalType::ToInternalUserBalance(account) => {
                    self.internal_transfer_asset(
                        events,
                        AccountOrDexId::Dex(dex_id.clone()),
                        AccountOrDexId::Account(account.clone()),
                        asset_id.clone(),
                        amount,
                    );
                }
                AssetWithdrawalType::ToInternalDexBalance(other_dex_id) => {
                    self.internal_transfer_asset(
                        events,
                        AccountOrDexId::Dex(dex_id.clone()),
                        AccountOrDexId::Dex(other_dex_id.clone()),
                        asset_id.clone(),
                        amount,
                    );
                }
                AssetWithdrawalType::WithdrawUnderlyingAsset(to_account_id) => {
                    self.internal_withdraw(
                        events,
                        asset_id.clone(),
                        DirectWithdrawAmount::Exact(amount),
                        Some(to_account_id.clone()),
                        AccountOrDexId::Dex(dex_id.clone()),
                    )
                    .detach();
                }
            }
        }
        self.internal_collect_protocol_fees(events, &dex_id, response.protocol_fees);

        if !response.add_storage_deposit.is_zero() {
            let storage_deposit = TokenAmount::new(response.add_storage_deposit.as_yoctonear());
            self.internal_decrease_assets(
                events,
                AccountOrDexId::Dex(dex_id.clone()),
                AssetId::Near,
                storage_deposit,
            );
            self.total_in_custody
                .entry(AssetId::Near)
                .and_modify(|b| {
                    *b = b.checked_sub(storage_deposit).unwrap_or_else(|| {
                        panic!(
                            "Balance underflow for contract and asset Near: {} - {} < {}",
                            b,
                            storage_deposit,
                            u128::MIN,
                        )
                    })
                })
                .or_insert_with(|| {
                    panic!(
                        "Failed to convert NEAR to dex storage deposit: asset Near not registered in total_in_custody"
                    )
                });
            self.dex_storage_balances
                .deposit(&dex_id, response.add_storage_deposit);
        }

        self.dex_storage.flush();
        let storage_usage_after = near_sdk::env::storage_usage();
        self.dex_storage_balances
            .charge(&dex_id, storage_usage_before, storage_usage_after);

        Base64VecU8::from(response.response)
    }

    pub(crate) fn internal_simulate_swap_simple(
        &self,
        dex_id: DexId,
        module: &Module,
        message: Base64VecU8,
        trader: intear_dex_common::Caller,
        asset_in: AssetId,
        asset_out: AssetId,
        amount: SwapRequestAmount,
        referrer: Option<AccountId>,
        referral_fees: ReferralFees,
        quote_improvement_fee: Option<QuoteImprovementFee>,
        oracle_response: Option<&OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
    ) -> Result<SimulatedSwap, String> {
        let referral_fees = self.payable_referral_fees(referral_fees, &asset_in);
        let swap_request = SwapRequest {
            message,
            asset_in,
            asset_out,
            amount: match amount {
                SwapRequestAmount::ExactIn(amount_in) => SwapRequestAmount::ExactIn(
                    amount_in_after_fees(amount_in, &referral_fees.amounts_out_of(amount_in)),
                ),
                SwapRequestAmount::ExactOut(_) => amount,
            },
            referrer: referrer.clone(),
        };

        let dex_run = Self::run_wasm_function(
            module,
            &dex_id,
            CallType::Trade {
                dex_storage: &self.dex_storage,
                trader,
                pending_storage_updates: HashMap::new(),
            },
            near_sdk::borsh::to_vec(&swap_request).expect("Failed to serialize swap request"),
            "swap",
            &self.dex_storage_balances,
            referrer,
            oracle_response,
            fee_discount,
            &self.protocol_fee_balances,
        )
        .map_err(|err| format!("Running wasm failed: {err}"))?;
        let response: SwapResponse =
            near_sdk::borsh::from_slice(&dex_run.response.ok_or("No response from swap")?)
                .map_err(|_| "Failed to deserialize swap response")?;
        match swap_request.amount {
            SwapRequestAmount::ExactIn(exact_in) if exact_in != response.amount_in => {
                return Err("Amount in does not match".to_string());
            }
            SwapRequestAmount::ExactOut(exact_out) if exact_out != response.amount_out => {
                return Err("Amount out does not match".to_string());
            }
            _ => (),
        }
        let referral_fees_paid: Vec<_> = match amount {
            SwapRequestAmount::ExactIn(amount_in) => referral_fees.amounts_out_of(amount_in),
            SwapRequestAmount::ExactOut(_) => referral_fees.amounts_on_top_of(response.amount_in),
        }
        .into_iter()
        .filter(|(_, fee)| !fee.is_zero())
        .collect();
        let quote_improvement_fee_paid = quote_improvement_fee.and_then(
            |QuoteImprovementFee {
                 quote_expected_amount,
                 quote_improvement_receiver,
             }| {
                let (improved_asset, improvement) = match swap_request.amount {
                    SwapRequestAmount::ExactIn(_) => (
                        &swap_request.asset_out,
                        response.amount_out.checked_sub(quote_expected_amount)?,
                    ),
                    SwapRequestAmount::ExactOut(_) => (
                        &swap_request.asset_in,
                        quote_expected_amount.checked_sub(amount_in_with_fees(
                            response.amount_in,
                            &referral_fees_paid,
                        ))?,
                    ),
                };
                let receiver_registered = self.asset_is_registered(
                    AccountOrDexId::Account(quote_improvement_receiver.clone()),
                    improved_asset.clone(),
                );
                (receiver_registered && !improvement.is_zero())
                    .then_some((quote_improvement_receiver, improvement))
            },
        );

        Ok(SimulatedSwap {
            referral_fees_paid,
            quote_improvement_fee_paid,
            dex_id,
            request: swap_request,
            response,
            pending_storage_updates: dex_run.pending_storage_updates,
            dex_events: dex_run.dex_events,
        })
    }

    pub(crate) fn internal_dex_view(
        &self,
        dex_id: DexId,
        method: String,
        args: Base64VecU8,
    ) -> Base64VecU8 {
        expect!(
            method != "swap",
            "Method name 'swap' is reserved for the swap operation"
        );

        let module = self.translated_dex_codes.load(&dex_id);
        let dex_run = Self::run_wasm_function(
            &module,
            &dex_id,
            CallType::View {
                dex_storage: &self.dex_storage,
            },
            args.0,
            &method,
            &self.dex_storage_balances,
            None,
            None,
            None,
            &self.protocol_fee_balances,
        )
        .unwrap_or_else(|err| panic!("Running wasm failed: {err}"));

        Base64VecU8::from(dex_run.response.unwrap_or_default())
    }

    pub(crate) fn internal_register_assets(
        &mut self,
        asset_ids: Vec<AssetId>,
        r#for: Option<AccountOrDexId>,
        storage_payer: AccountId,
    ) {
        expect!(!asset_ids.is_empty(), "No assets to register");
        let r#for = r#for.unwrap_or_else(|| AccountOrDexId::Account(storage_payer.clone()));
        let storage_usage_before = near_sdk::env::storage_usage();
        let asset_balances = self.asset_balances_or_new(&r#for);
        for asset_id in &asset_ids {
            if !asset_balances.contains_key(asset_id) {
                asset_balances.insert(asset_id.clone(), TokenAmount::ZERO);
            }
        }
        asset_balances.flush();
        for asset_id in asset_ids {
            if self.total_in_custody.get(&asset_id).is_none() {
                self.total_in_custody.insert(asset_id, TokenAmount::ZERO);
            }
        }
        self.user_balances.flush();
        self.dex_balances.flush();
        self.total_in_custody.flush();
        let storage_usage_after = near_sdk::env::storage_usage();
        self.user_storage_balances.charge(
            &storage_payer,
            storage_usage_before,
            storage_usage_after,
        );
    }

    pub(crate) fn internal_withdraw(
        &mut self,
        events: &mut CallEvents,
        asset_id: AssetId,
        amount: DirectWithdrawAmount,
        withdraw_to: Option<AccountId>,
        withdraw_from: AccountOrDexId,
    ) -> PromiseOrValue<bool> {
        let amount = match amount {
            DirectWithdrawAmount::Full { at_least } => {
                let balance = self
                    .asset_balance_of(withdraw_from.clone(), asset_id.clone())
                    .unwrap_or_default();
                let at_least = at_least.unwrap_or_default();
                if balance >= at_least {
                    balance
                } else {
                    panic!("Not enough balance for withdraw {asset_id}: {balance} < {at_least}");
                }
            }
            DirectWithdrawAmount::Exact(amount) => amount,
        };
        if amount.is_zero() {
            return PromiseOrValue::Value(true);
        }
        self.internal_decrease_assets(events, withdraw_from.clone(), asset_id.clone(), amount);
        self.total_in_custody
            .entry(asset_id.clone())
            .and_modify(|b| {
                *b = b.checked_sub(amount).unwrap_or_else(|| {
                    panic!(
                        "Balance underflow for contract and asset {asset_id}: {} - {} < {}",
                        b,
                        amount,
                        u128::MIN,
                    )
                })
            })
            .or_insert_with(|| {
                panic!(
                    "Failed to withdraw assets from contract tracked balance: asset {asset_id} not registered"
                )
            });

        let withdraw_to = withdraw_to.unwrap_or_else(|| match withdraw_from.clone() {
            AccountOrDexId::Account(account) => account,
            AccountOrDexId::Dex(_) => {
                panic!("withdraw_to must be present when withdrawing from a dex")
            }
        });
        self.internal_withdraw_unchecked(asset_id, amount, withdraw_to, withdraw_from)
    }

    /// Withdraws assets without reducing or checking any balances.
    pub(crate) fn internal_withdraw_unchecked(
        &mut self,
        asset_id: AssetId,
        amount: TokenAmount,
        withdraw_to: AccountId,
        withdraw_from: AccountOrDexId,
    ) -> PromiseOrValue<bool> {
        const GAS_FOR_WITHDRAWAL_CALLBACK: Gas = Gas::from_tgas(5);

        PromiseOrValue::Promise(
            Self::transfer_asset_promise(&asset_id, amount, withdraw_to.clone()).then(
                Self::ext(near_sdk::env::current_account_id())
                    .with_static_gas(GAS_FOR_WITHDRAWAL_CALLBACK)
                    .after_withdraw(asset_id, amount, withdraw_to, withdraw_from),
            ),
        )
    }

    /// Sends assets from this contract's account, without touching any balances.
    pub(crate) fn transfer_asset_promise(
        asset_id: &AssetId,
        amount: TokenAmount,
        to: AccountId,
    ) -> Promise {
        const GAS_FOR_FT_TRANSFER: Gas = Gas::from_tgas(10);
        const GAS_FOR_NFT_TRANSFER: Gas = Gas::from_tgas(10);
        const GAS_FOR_MT_TRANSFER: Gas = Gas::from_tgas(10);

        match asset_id {
            AssetId::Near => Promise::new(to).transfer(NearToken::from_yoctonear(amount.get())),
            AssetId::Nep141(contract_id) => ext_ft_core::ext(contract_id.clone())
                .with_attached_deposit(NearToken::from_yoctonear(1))
                .with_static_gas(GAS_FOR_FT_TRANSFER)
                .ft_transfer(to, U128(amount.get()), None),
            AssetId::Nep171(contract_id, token_id) => ext_nft_core::ext(contract_id.clone())
                .with_attached_deposit(NearToken::from_yoctonear(1))
                .with_static_gas(GAS_FOR_NFT_TRANSFER)
                .nft_transfer(to, token_id.clone(), None, None),
            AssetId::Nep245(contract_id, token_id) => Promise::new(contract_id.clone())
                .function_call(
                    "mt_transfer",
                    near_sdk::serde_json::json!({
                        "receiver_id": to,
                        "token_id": token_id,
                        "amount": amount,
                        "approval": null,
                        "memo": null,
                    })
                    .to_string()
                    .into_bytes(),
                    NearToken::from_yoctonear(1),
                    GAS_FOR_MT_TRANSFER,
                ),
        }
    }

    pub(crate) fn internal_execute_operations(
        &mut self,
        events: &mut CallEvents,
        operations: Vec<Operation>,
        trader: intear_dex_common::Caller,
        mut anon_swap_available_assets: Option<HashMap<AssetId, TokenAmount>>,
        referrer: Option<AccountId>,
        mut referral_fees_of_first_swap: ReferralFees,
        oracle_response: Option<&OracleResponse>,
        fee_discount: Option<FeeDiscountFraction>,
    ) -> Option<Promise> {
        if let Some(Operation::OracleRequest { .. }) = operations.first() {
            return Some(self.internal_wait_for_oracle(
                events,
                operations,
                trader,
                anon_swap_available_assets,
                referrer,
                referral_fees_of_first_swap,
                fee_discount,
            ));
        }
        let by = trader.alleged_account_id().clone();
        let fully_authorized = anon_swap_available_assets.as_ref().is_none();
        let mut last_output = None;
        for operation in operations {
            match operation {
                Operation::RegisterAssets { asset_ids, r#for } => {
                    if !fully_authorized {
                        panic!("Operation only available in execute_actions");
                    }
                    self.internal_register_assets(asset_ids, r#for, by.clone());
                }
                Operation::Withdraw {
                    asset_id,
                    amount,
                    to,
                    rescue_address,
                } => {
                    if let Some(anonymous_assets) = &mut anon_swap_available_assets {
                        let asset_balance = anonymous_assets
                            .get_mut(&asset_id)
                            .expect("Asset to withdraw not found in anonymous assets");
                        let amount = match amount {
                            WithdrawAmount::Full { at_least } => {
                                if let Some(at_least) = at_least {
                                    if *asset_balance >= at_least {
                                        *asset_balance
                                    } else {
                                        panic!(
                                            "Not enough balance for withdrawal of {asset_id}: {} < {}",
                                            asset_balance, at_least,
                                        );
                                    }
                                } else {
                                    *asset_balance
                                }
                            }
                            WithdrawAmount::Exact(amount) => amount,
                            WithdrawAmount::PreviousSwapOutput => match &last_output {
                                Some((last_asset_out, amount)) => {
                                    if *last_asset_out == asset_id {
                                        *amount
                                    } else {
                                        panic!(
                                            "PreviousSwapOutput can only be used if the last swap asset out matches the withdraw asset"
                                        );
                                    }
                                }
                                None => panic!(
                                    "PreviousSwapOutput can only be used after a swap, in the same operation batch"
                                ),
                            },
                        };
                        if !amount.is_zero() {
                            *asset_balance = asset_balance
                                .checked_sub(amount)
                                .expect("Not enough balance in anonymous assets");
                            let rescue_address = if self.asset_is_registered(
                                AccountOrDexId::Account(by.clone()),
                                asset_id.clone(),
                            ) {
                                by.clone()
                            } else if let Some(rescue_address) = rescue_address {
                                self.assert_asset_registered(
                                    AccountOrDexId::Account(rescue_address.clone()),
                                    asset_id.clone(),
                                );
                                rescue_address.clone()
                            } else {
                                panic!(
                                    "No rescue address provided and user doesn't have a registered balance for this asset"
                                );
                            };
                            self.total_in_custody
                            .entry(asset_id.clone())
                            .and_modify(|b| {
                                *b = b.checked_sub(amount).unwrap_or_else(|| {
                                    panic!(
                                        "Balance underflow for contract and asset {asset_id}: {} - {} < {}",
                                        b,
                                        amount,
                                        u128::MIN,
                                    )
                                })
                            })
                            .or_insert_with(|| {
                                panic!(
                                    "Failed to withdraw assets from contract tracked balance: asset not registered"
                                )
                            });
                            self.internal_withdraw_unchecked(
                                asset_id,
                                amount,
                                to.unwrap_or_else(|| by.clone()),
                                AccountOrDexId::Account(rescue_address.clone()),
                            )
                            .detach();
                        }
                    } else {
                        self.internal_withdraw(
                            events,
                            asset_id.clone(),
                            match amount {
                                WithdrawAmount::Full { at_least } => DirectWithdrawAmount::Full { at_least },
                                WithdrawAmount::Exact(amount) => DirectWithdrawAmount::Exact(amount),
                                WithdrawAmount::PreviousSwapOutput => {
                                    match &last_output {
                                        Some((last_asset_out, amount)) => {
                                            if *last_asset_out == asset_id {
                                                DirectWithdrawAmount::Exact(*amount)
                                            } else {
                                                panic!("PreviousSwapOutput can only be used if the last swap asset out matches the withdraw asset");
                                            }
                                        }
                                        None => panic!("PreviousSwapOutput can only be used after a swap, in the same operation batch"),
                                    }
                                },
                            },
                            to,
                            AccountOrDexId::Account(by.clone()),
                        )
                        .detach();
                    }
                }
                Operation::SwapSimple {
                    dex_id,
                    message,
                    asset_in,
                    asset_out,
                    amount,
                    constraint,
                    quote_improvement_fee,
                } => {
                    let amount = self.swap_request_amount(
                        amount,
                        &asset_in,
                        &last_output,
                        anon_swap_available_assets.as_ref(),
                        &by,
                    );
                    let (_amount_in, amount_out) = self.internal_swap_simple(
                        events,
                        dex_id,
                        message,
                        asset_in,
                        asset_out.clone(),
                        amount,
                        match &mut anon_swap_available_assets {
                            Some(assets) => TradeAccount::Sandboxed {
                                assets,
                                trader: trader.clone(),
                            },
                            None => TradeAccount::User(by.clone()),
                        },
                        referrer.clone(),
                        std::mem::take(&mut referral_fees_of_first_swap),
                        constraint,
                        quote_improvement_fee,
                        oracle_response,
                        fee_discount,
                    );
                    last_output = Some((asset_out, amount_out));
                }
                Operation::SwapAdvanced {
                    asset_in,
                    asset_out,
                    amount,
                    constraint,
                    quote_improvement_fee,
                    options,
                    mode,
                } => {
                    let amount = self.swap_request_amount(
                        amount,
                        &asset_in,
                        &last_output,
                        anon_swap_available_assets.as_ref(),
                        &by,
                    );
                    let (_amount_in, amount_out) = self.internal_swap_advanced(
                        events,
                        options,
                        mode,
                        asset_in,
                        asset_out.clone(),
                        amount,
                        match &mut anon_swap_available_assets {
                            Some(assets) => TradeAccount::Sandboxed {
                                assets,
                                trader: trader.clone(),
                            },
                            None => TradeAccount::User(by.clone()),
                        },
                        referrer.clone(),
                        std::mem::take(&mut referral_fees_of_first_swap),
                        constraint,
                        quote_improvement_fee,
                        oracle_response,
                        fee_discount,
                    );
                    last_output = Some((asset_out, amount_out));
                }
                Operation::DexCall {
                    dex_id,
                    method,
                    args,
                    attached_assets,
                } => {
                    self.internal_dex_call(
                        events,
                        dex_id,
                        method,
                        args,
                        attached_assets,
                        trader.clone(),
                        anon_swap_available_assets.as_mut(),
                        referrer.clone(),
                        oracle_response,
                        fee_discount,
                    );
                }
                Operation::TransferAsset {
                    to,
                    asset_id,
                    amount,
                } => match &mut anon_swap_available_assets {
                    Some(assets) => {
                        let asset_balance = assets
                            .get_mut(&asset_id)
                            .expect("Asset to transfer not found in anonymous assets");
                        *asset_balance = asset_balance
                            .checked_sub(amount)
                            .expect("Not enough balance in anonymous assets");
                        self.internal_increase_assets(events, to, asset_id, amount);
                    }
                    None => {
                        self.internal_transfer_asset(
                            events,
                            AccountOrDexId::Account(by.clone()),
                            to,
                            asset_id,
                            amount,
                        );
                    }
                },
                Operation::StorageDeposit { amount, r#for } => {
                    if let Some(sandboxed_assets) = &mut anon_swap_available_assets {
                        let near_balance = sandboxed_assets
                            .get_mut(&AssetId::Near)
                            .expect("Near balance not found in anonymous assets");
                        *near_balance = near_balance
                            .checked_sub(amount)
                            .expect("Not enough near balance in anonymous assets");
                    } else {
                        self.internal_decrease_assets(
                            events,
                            AccountOrDexId::Account(by.clone()),
                            AssetId::Near,
                            amount,
                        );
                    }
                    self.total_in_custody
                        .entry(AssetId::Near)
                        .and_modify(|b| {
                            *b = b.checked_sub(amount).unwrap_or_else(|| {
                                panic!(
                                    "Balance underflow for contract and asset Near: {} - {} < {}",
                                    b,
                                    amount,
                                    u128::MIN,
                                )
                            })
                        })
                        .or_insert_with(|| {
                            panic!(
                                "Failed to convert NEAR to storage deposit: asset Near not registered in total_in_custody"
                            )
                        });
                    match r#for {
                        Some(AccountOrDexId::Account(account)) => {
                            self.user_storage_balances.storage_deposit(
                                account,
                                Some(false),
                                NearToken::from_yoctonear(amount.get()),
                            );
                        }
                        Some(AccountOrDexId::Dex(dex_id)) => {
                            self.dex_storage_balances.storage_deposit(
                                dex_id,
                                Some(false),
                                NearToken::from_yoctonear(amount.get()),
                            );
                        }
                        None => {
                            panic!("r#for is required for StorageDeposit operation");
                        }
                    }
                }
                Operation::OracleRequest { .. } => {
                    panic!("Only the first operation can be an oracle request");
                }
                Operation::RespondToOracleRequest {
                    oracle_key,
                    request_hash,
                    response,
                    nonces,
                    signature,
                } => self.internal_respond_to_oracle_request(
                    oracle_key,
                    request_hash,
                    response,
                    nonces,
                    signature,
                ),
            }
        }
        for (asset_id, amount) in anon_swap_available_assets.unwrap_or_default() {
            expect!(
                amount.is_zero(),
                "Sandboxed assets must be empty after execution. Did you forget to withdraw {} {asset_id}?",
                amount
            );
        }
        None
    }
}

fn amount_in_after_fees(
    amount_in: TokenAmount,
    referral_fees_paid: &[(AccountId, TokenAmount)],
) -> TokenAmount {
    referral_fees_paid
        .iter()
        .try_fold(amount_in, |amount, (_, fee)| amount.checked_sub(*fee))
        .expect("Referral fees exceed the amount in")
}

fn amount_in_with_fees(
    dex_amount_in: TokenAmount,
    referral_fees_paid: &[(AccountId, TokenAmount)],
) -> TokenAmount {
    referral_fees_paid
        .iter()
        .try_fold(dex_amount_in, |amount, (_, fee)| amount.checked_add(*fee))
        .expect("Overflow")
}

#[near]
impl DexEngine {
    #[private]
    pub fn after_withdraw(
        &mut self,
        asset_id: AssetId,
        amount: TokenAmount,
        withdraw_to: AccountId,
        withdraw_from: AccountOrDexId,
        #[callback_result] result: Result<(), PromiseError>,
    ) -> bool {
        let mut events = CallEvents::default();
        let withdrawn = match result {
            Ok(()) => {
                IntearDexEvent::Withdraw {
                    from: withdraw_from,
                    to: withdraw_to,
                    asset_id,
                    amount,
                }
                .emit();
                true
            }
            Err(error) => {
                if self.asset_is_registered(
                    AccountOrDexId::Account(withdraw_to.clone()),
                    asset_id.clone(),
                ) {
                    near_sdk::env::log_str(&format!(
                        "Refunding to {withdraw_to} (recipient) because withdrawal to {withdraw_to} failed: {error:?}"
                    ));
                    self.internal_increase_assets(
                        &mut events,
                        AccountOrDexId::Account(withdraw_to.clone()),
                        asset_id.clone(),
                        amount,
                    );
                } else if self.asset_is_registered(withdraw_from.clone(), asset_id.clone()) {
                    near_sdk::env::log_str(&format!(
                        "Refunding to {withdraw_from} (rescue) because withdrawal to {withdraw_to} failed: {error:?}"
                    ));
                    self.internal_increase_assets(
                        &mut events,
                        withdraw_from,
                        asset_id.clone(),
                        amount,
                    );
                } else {
                    panic!(
                        "No registered balance found for withdrawal from {withdraw_to} (recipient) or {withdraw_from} (rescue). Assets are lost."
                    );
                }
                self.total_in_custody
                    .entry(asset_id.clone())
                    .and_modify(|b| {
                        *b = b.checked_add(amount).unwrap_or_else(|| {
                            panic!(
                                "Balance overflow for contract and asset {asset_id}: {} + {} > {}",
                                b,
                                amount,
                                u128::MAX
                            )
                        });
                    })
                    .or_insert_with(|| {
                        panic!("Failed to refund assets to contract tracked balance: asset not registered")
                    });
                false
            }
        };
        events.emit();
        withdrawn
    }
}
