use std::collections::HashMap;

use intear_dex_common::{
    AssetId, Caller, DexId, ProtocolFees, SwapRequestAmount, TokenAmount, expect,
};
use intear_dex_types::{
    AccountOrDexId, IntearDexEvent, PROTOCOL_FEES_MSG, ProtocolFeeOracleRequest, ProtocolFeeRoute,
    ProtocolFeeSwap, ReferralFees, StakingContract,
};
use near_contract_standards::fungible_token::core::ext_ft_core;
use near_sdk::{
    AccountId, Gas, GasWeight, NearToken, Promise, PromiseError, PublicKeyHandle,
    json_types::{Base64VecU8, U128},
    near,
    serde_json::json,
};

use crate::{
    DexEngine, DexEngineExt, OracleResponse,
    call_events::CallEvents,
    internal_operations::TradeAccount,
    oracle::{
        GAS_FOR_AFTER_ORACLE_OPERATIONS, MAX_ORACLE_REQUEST_BYTES, MAX_ORACLE_RESPONSE_BYTES,
        OracleFee, OracleRequestOutcome, oracle_yield_id,
    },
};

const GAS_FOR_PROTOCOL_FEES_TRANSFER_CALL: Gas = Gas::from_tgas(50);
const GAS_FOR_AFTER_PROTOCOL_FEES_SENT: Gas = Gas::from_tgas(10);
pub const GAS_FOR_PROTOCOL_FEE_SWAP: Gas = Gas::from_tgas(30);

#[near]
impl DexEngine {
    /// Set the contract that `send_protocol_fees` sends to. Its token can't change once set, as
    /// routes end in it.
    #[payable]
    #[private]
    pub fn set_staking_contract(&mut self, staking_contract: StakingContract) {
        near_sdk::assert_one_yocto();
        if let Some(current) = &self.staking_contract {
            expect!(
                current.token_id == staking_contract.token_id,
                "The staking token can't change from {}",
                current.token_id
            );
        }
        let staking_token = AssetId::Nep141(staking_contract.token_id.clone());
        if !self.protocol_fee_balances.contains_key(&staking_token) {
            self.protocol_fee_balances
                .insert(staking_token, TokenAmount::ZERO);
        }
        self.staking_contract = Some(staking_contract);
    }

    /// Set how `swap_protocol_fees` swaps the protocol fees in `asset_id`, which makes dexes take
    /// them in it from then on
    #[payable]
    #[private]
    pub fn set_protocol_fee_route(&mut self, asset_id: AssetId, route: ProtocolFeeRoute) {
        near_sdk::assert_one_yocto();
        let Some(staking_contract) = &self.staking_contract else {
            panic!("No staking contract is set");
        };
        let staking_token = AssetId::Nep141(staking_contract.token_id.clone());
        expect!(
            asset_id != staking_token,
            "Protocol fees in the staking token are sent without swapping"
        );
        expect!(
            let Some(last_swap) = route.swaps.last(),
            "The route must have at least one swap"
        );
        expect!(
            last_swap.asset_out == staking_token,
            "The route must end in the staking token {staking_token}"
        );
        if let Some(oracle_request) = &route.oracle_request {
            expect!(
                oracle_request.request.0.len() <= MAX_ORACLE_REQUEST_BYTES,
                "Request is more than {MAX_ORACLE_REQUEST_BYTES} bytes"
            );
            // Fails if the oracle doesn't take fees in the asset that the route swaps
            self.internal_oracle_fee(&oracle_request.oracle_key, &asset_id);
        }
        if !self.protocol_fee_balances.contains_key(&asset_id) {
            self.protocol_fee_balances
                .insert(asset_id.clone(), TokenAmount::ZERO);
        }
        self.protocol_fee_routes.insert(asset_id, route);
    }

    /// Swap the protocol fees in `asset_id`, for the staking token, which stays in the protocol fees
    /// until `send_protocol_fees`. When the route makes an oracle request, the swaps run once the
    /// oracle responds, with [`GAS_FOR_PROTOCOL_FEE_SWAP`] for each that this call attaches, and
    /// its fee is paid from the protocol fees in `asset_id` if they run.
    pub fn swap_protocol_fees(&mut self, asset_id: AssetId) {
        self.assert_not_paused();
        let Some(route) = self.protocol_fee_routes.get(&asset_id).cloned() else {
            panic!("Protocol fees in {asset_id} have no route");
        };
        let oracle_fee = route.oracle_request.as_ref().map(|oracle_request| {
            let oracle_fee = self.internal_oracle_fee(&oracle_request.oracle_key, &asset_id);
            self.internal_decrease_protocol_fees(&asset_id, oracle_fee.amount);
            oracle_fee
        });
        let amount_in = self.protocol_fee_balance(&asset_id);
        expect!(
            oracle_fee.as_ref().is_none_or(|fee| fee
                .amount
                .checked_mul(10)
                .expect("Oracle fee is too high")
                < amount_in),
            "Swap amount should be at least 10x higher than the oracle fee"
        );
        expect!(
            !amount_in.is_zero(),
            "No protocol fees in {asset_id} to swap"
        );
        self.internal_decrease_protocol_fees(&asset_id, amount_in);
        let mut events = CallEvents::default();
        match route.oracle_request.zip(oracle_fee) {
            Some((oracle_request, oracle_fee)) => self
                .internal_wait_for_oracle_to_swap_protocol_fees(
                    asset_id,
                    amount_in,
                    oracle_request,
                    oracle_fee,
                    route.swaps,
                )
                .as_return()
                .detach(),
            None => self.internal_swap_protocol_fees(
                &mut events,
                asset_id,
                amount_in,
                &route.swaps,
                None,
            ),
        }
        events.emit();
    }

    /// Send the staking token that protocol fees were swapped for, and the fees taken in it, to
    /// the staking contract.
    pub fn send_protocol_fees(&mut self) -> Promise {
        self.assert_not_paused();
        let Some(StakingContract {
            account_id: staking_contract_id,
            token_id,
        }) = self.staking_contract.clone()
        else {
            panic!("No staking contract is set");
        };
        let staking_token = AssetId::Nep141(token_id.clone());
        let amount = self.protocol_fee_balance(&staking_token);
        expect!(!amount.is_zero(), "No protocol fees to send");
        self.internal_decrease_protocol_fees(&staking_token, amount);
        let in_custody = self
            .total_in_custody
            .get_mut(&staking_token)
            .expect("Protocol fees are in custody");
        *in_custody = in_custody
            .checked_sub(amount)
            .expect("Protocol fees are in custody");
        ext_ft_core::ext(token_id)
            .with_attached_deposit(NearToken::from_yoctonear(1))
            .with_static_gas(GAS_FOR_PROTOCOL_FEES_TRANSFER_CALL)
            .ft_transfer_call(
                staking_contract_id.clone(),
                U128(amount.get()),
                None,
                PROTOCOL_FEES_MSG.to_string(),
            )
            .then(
                Self::ext(near_sdk::env::current_account_id())
                    .with_static_gas(GAS_FOR_AFTER_PROTOCOL_FEES_SENT)
                    .after_protocol_fees_sent(staking_contract_id, staking_token, amount),
            )
    }

    #[private]
    pub fn after_protocol_fees_sent(
        &mut self,
        staking_contract_id: AccountId,
        staking_token: AssetId,
        amount: TokenAmount,
        #[callback_result] used: Result<U128, PromiseError>,
    ) {
        let used = used.map_or(TokenAmount::ZERO, |used| TokenAmount::new(used.0));
        let refunded = amount
            .checked_sub(used)
            .expect("The staking contract took more than it was sent");
        if !used.is_zero() {
            IntearDexEvent::ProtocolFeesSent {
                staking_contract_id,
                asset_id: staking_token.clone(),
                amount: used,
            }
            .emit();
        }
        if !refunded.is_zero() {
            near_sdk::env::log_str(&format!(
                "The staking contract didn't take {refunded} {staking_token}"
            ));
            self.internal_increase_protocol_fees(&staking_token, refunded);
            let in_custody = self
                .total_in_custody
                .get_mut(&staking_token)
                .expect("The staking token was in custody before it was sent");
            *in_custody = in_custody.checked_add(refunded).expect("Custody overflow");
        }
    }

    /// Run the swaps of protocol fees with the response that the oracle resumed them with, if
    /// it responded in time
    #[private]
    pub fn after_oracle_response_to_swap_protocol_fees(
        &mut self,
        oracle_key: PublicKeyHandle,
        dex_id: DexId,
        request: Base64VecU8,
        asset_id: AssetId,
        amount_in: TokenAmount,
        swaps: Vec<ProtocolFeeSwap>,
    ) -> OracleRequestOutcome {
        let Ok(response) = near_sdk::env::promise_result_checked(0, MAX_ORACLE_RESPONSE_BYTES)
        else {
            near_sdk::env::log_str("Oracle didn't respond in time");
            return OracleRequestOutcome::OracleTimedOut;
        };
        self.assert_not_paused();
        let oracle_response = OracleResponse {
            oracle_key,
            dex_id,
            request: request.0,
            response,
        };
        let mut events = CallEvents::default();
        self.internal_swap_protocol_fees(
            &mut events,
            asset_id,
            amount_in,
            &swaps,
            Some(&oracle_response),
        );
        events.emit();
        OracleRequestOutcome::OperationsRan
    }

    /// Pay the oracle its fee if the swaps ran with its response, and else put back the protocol
    /// fees and the fee. Protocol fees pay only for swaps that ran, since anyone can start swaps
    /// that fail after the oracle responds, such as with too little gas left for them.
    #[private]
    pub fn after_oracle_operations_to_swap_protocol_fees(
        &mut self,
        asset_id: AssetId,
        amount_in: TokenAmount,
        oracle_fee: OracleFee,
        #[callback_result] outcome: Result<OracleRequestOutcome, PromiseError>,
    ) {
        if outcome.is_err() {
            near_sdk::env::log_str("Swapping protocol fees after the oracle request failed");
        }
        let mut events = CallEvents::default();
        match outcome {
            Ok(OracleRequestOutcome::OperationsRan) => {
                self.internal_increase_assets(
                    &mut events,
                    AccountOrDexId::Account(oracle_fee.receiver_id),
                    oracle_fee.asset_id,
                    oracle_fee.amount,
                );
            }
            Ok(OracleRequestOutcome::OracleTimedOut) | Err(_) => {
                self.internal_increase_protocol_fees(&oracle_fee.asset_id, oracle_fee.amount);
                self.internal_increase_protocol_fees(&asset_id, amount_in);
            }
        }
        events.emit();
    }

    pub fn get_staking_contract(&self) -> Option<StakingContract> {
        self.staking_contract.clone()
    }

    /// Protocol fees that haven't been sent to the staking contract, by asset
    pub fn get_protocol_fee_balances(&self) -> HashMap<AssetId, TokenAmount> {
        self.protocol_fee_balances
            .iter()
            .map(|(asset_id, balance)| (asset_id.clone(), *balance))
            .collect()
    }

    pub fn get_protocol_fee_routes(&self) -> HashMap<AssetId, ProtocolFeeRoute> {
        self.protocol_fee_routes
            .iter()
            .map(|(asset_id, route)| (asset_id.clone(), route.clone()))
            .collect()
    }
}

impl DexEngine {
    /// Moves the protocol fees that a dex took out of its balance
    pub(crate) fn internal_collect_protocol_fees(
        &mut self,
        events: &mut CallEvents,
        dex_id: &DexId,
        protocol_fees: ProtocolFees,
    ) {
        for (asset_id, amount) in protocol_fees.0 {
            expect!(
                self.protocol_fee_balances.contains_key(&asset_id),
                "Dex {dex_id} took protocol fees in {asset_id}, which the engine doesn't take"
            );
            self.internal_decrease_assets(
                events,
                AccountOrDexId::Dex(dex_id.clone()),
                asset_id.clone(),
                amount,
            );
            self.internal_increase_protocol_fees(&asset_id, amount);
        }
    }

    /// Swaps `amount_in` of protocol fees in `asset_id` through `swaps`, and adds the output to the
    /// protocol fees
    fn internal_swap_protocol_fees(
        &mut self,
        events: &mut CallEvents,
        asset_id: AssetId,
        amount_in: TokenAmount,
        swaps: &[ProtocolFeeSwap],
        oracle_response: Option<&OracleResponse>,
    ) {
        let trader = Caller::Direct(near_sdk::env::current_account_id());
        let mut assets = HashMap::from([(asset_id.clone(), amount_in)]);
        let mut swap_asset_in = asset_id;
        let mut swap_amount_in = amount_in;
        for ProtocolFeeSwap {
            dex_id,
            message,
            asset_out,
        } in swaps
        {
            let (_amount_in, amount_out) = self.internal_swap_simple(
                events,
                dex_id.clone(),
                message.clone(),
                swap_asset_in,
                asset_out.clone(),
                SwapRequestAmount::ExactIn(swap_amount_in),
                TradeAccount::Sandboxed {
                    assets: &mut assets,
                    trader: trader.clone(),
                },
                None,
                ReferralFees::default(),
                None,
                None,
                oracle_response,
                None,
            );
            swap_asset_in = asset_out.clone();
            swap_amount_in = amount_out;
        }
        for (asset_id, amount) in assets {
            if !amount.is_zero() {
                self.internal_increase_protocol_fees(&asset_id, amount);
            }
        }
    }

    /// Makes the swaps wait for the oracle's response, which `oracle_fee` pays for
    fn internal_wait_for_oracle_to_swap_protocol_fees(
        &mut self,
        asset_id: AssetId,
        amount_in: TokenAmount,
        oracle_request: ProtocolFeeOracleRequest,
        oracle_fee: OracleFee,
        swaps: Vec<ProtocolFeeSwap>,
    ) -> Promise {
        let ProtocolFeeOracleRequest {
            oracle_key,
            dex_id,
            request,
            ..
        } = oracle_request;
        let nonce = near_sdk::env::random_seed_array();
        let yield_id = oracle_yield_id(&oracle_key, near_sdk::env::sha256_array(&request.0), nonce);
        IntearDexEvent::OracleRequest {
            oracle_key: oracle_key.clone(),
            dex_id: dex_id.clone(),
            request: request.clone(),
            nonce: Base64VecU8(nonce.to_vec()),
        }
        .emit();
        Promise::new_yield_with_id(
            "after_oracle_response_to_swap_protocol_fees",
            json!({
                "oracle_key": oracle_key,
                "dex_id": dex_id,
                "request": request,
                "asset_id": asset_id,
                "amount_in": amount_in,
                "swaps": swaps,
            })
            .to_string(),
            NearToken::ZERO,
            GAS_FOR_PROTOCOL_FEE_SWAP.saturating_mul(swaps.len() as u64),
            GasWeight(1),
            yield_id,
        )
        .expect("Swaps with the same yield id already wait for an oracle")
        .then(
            Self::ext(near_sdk::env::current_account_id())
                .with_static_gas(GAS_FOR_AFTER_ORACLE_OPERATIONS)
                .with_unused_gas_weight(0)
                .after_oracle_operations_to_swap_protocol_fees(asset_id, amount_in, oracle_fee),
        )
    }

    fn protocol_fee_balance(&self, asset_id: &AssetId) -> TokenAmount {
        let Some(balance) = self.protocol_fee_balances.get(asset_id) else {
            panic!("Protocol fees aren't taken in {asset_id}");
        };
        *balance
    }

    fn internal_increase_protocol_fees(&mut self, asset_id: &AssetId, amount: TokenAmount) {
        let Some(balance) = self.protocol_fee_balances.get_mut(asset_id) else {
            panic!("Protocol fees aren't taken in {asset_id}");
        };
        *balance = balance.checked_add(amount).expect("Protocol fee overflow");
    }

    fn internal_decrease_protocol_fees(&mut self, asset_id: &AssetId, amount: TokenAmount) {
        let Some(balance) = self.protocol_fee_balances.get_mut(asset_id) else {
            panic!("Protocol fees aren't taken in {asset_id}");
        };
        *balance = balance.checked_sub(amount).unwrap_or_else(|| {
            panic!("Not enough protocol fees in {asset_id}: {balance} < {amount}")
        });
    }
}
