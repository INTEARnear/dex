use std::collections::HashMap;

use crypto_bigint::U256;
use intear_dex_common::{
    AssetId, AssetWithdrawRequest, AssetWithdrawalType, Caller, Dex, DexCallResponse, ProtocolFees,
    SwapRequest, SwapRequestAmount, SwapResponse, TokenAmount, env, expect,
};
use near_sdk::{BorshStorageKey, NearToken, PanicOnDefault, near, store::LookupMap};
use test_dex_types::{
    AddLiquidityArgs, AssetWithBalance, CreatePoolArgs, CreatePoolResponse, PoolId,
    RemoveLiquidityArgs, SimplePool, SwapMessage,
};

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOCATOR: intear_dex_common::BumpAllocator = intear_dex_common::BumpAllocator;

/// The dex that the engine's tests run: the simplest possible x*y=k pools,
/// with just one liquidity provider each, swaps of an asset for itself, and
/// swaps at a rate that an oracle responds with. See [`SwapMessage`].
#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct TestDex {
    pools: LookupMap<PoolId, SimplePool>,
    pool_counter: PoolId,
}

#[near(serializers=[borsh])]
#[derive(BorshStorageKey)]
enum StorageKey {
    Pools,
}

#[near]
impl Dex for TestDex {
    #[payable]
    #[result_serializer(borsh)]
    fn swap(&mut self, #[serializer(borsh)] request: SwapRequest) -> SwapResponse {
        let Ok(message) = near_sdk::borsh::from_slice(&request.message.0) else {
            panic!("Invalid message");
        };
        match message {
            SwapMessage::Same => {
                expect!(
                    request.asset_in == request.asset_out,
                    "Asset in and asset out must be the same"
                );
                let amount = match request.amount {
                    SwapRequestAmount::ExactIn(amount) => amount,
                    SwapRequestAmount::ExactOut(amount) => amount,
                };
                SwapResponse {
                    amount_in: amount,
                    amount_out: amount,
                    protocol_fees: ProtocolFees::default(),
                }
            }
            SwapMessage::Pool { pool_id } => self.swap_on_pool(request, pool_id),
            SwapMessage::SameWithProtocolFee { protocol_fee } => {
                expect!(
                    request.asset_in == request.asset_out,
                    "Asset in and asset out must be the same"
                );
                let SwapRequestAmount::ExactIn(amount_in) = request.amount else {
                    panic!("Only exact amounts in take a protocol fee");
                };
                let mut protocol_fees = ProtocolFees::default();
                protocol_fees.take_protocol_share(&request.asset_in, protocol_fee);
                SwapResponse {
                    amount_in,
                    amount_out: amount_in
                        .checked_sub(protocol_fee)
                        .expect("Protocol fee is more than the amount in"),
                    protocol_fees,
                }
            }
            SwapMessage::OracleRate {
                oracle_key,
                request: oracle_request,
            } => {
                let response = env::oracle_request(&oracle_key, oracle_request)
                    .expect("Oracle didn't respond");
                let rate: u128 = near_sdk::borsh::from_slice(&response).expect("Invalid rate");
                match request.amount {
                    SwapRequestAmount::ExactIn(amount_in) => SwapResponse {
                        amount_in,
                        amount_out: TokenAmount::new(
                            amount_in.get().checked_mul(rate).expect("Overflow"),
                        ),
                        protocol_fees: ProtocolFees::default(),
                    },
                    SwapRequestAmount::ExactOut(amount_out) => {
                        expect!(
                            amount_out.get().checked_rem(rate) == Some(0),
                            "Amount out must be a multiple of the rate"
                        );
                        SwapResponse {
                            amount_in: TokenAmount::new(
                                amount_out.get().checked_div(rate).unwrap(),
                            ),
                            amount_out,
                            protocol_fees: ProtocolFees::default(),
                        }
                    }
                }
            }
        }
    }
}

impl TestDex {
    fn swap_on_pool(&mut self, request: SwapRequest, pool_id: PoolId) -> SwapResponse {
        let Some(pool) = self.pools.get_mut(&pool_id) else {
            panic!("Pool not found");
        };
        expect!(
            pool.assets.0.asset_id == request.asset_in
                || pool.assets.1.asset_id == request.asset_in,
            "Invalid asset in"
        );
        expect!(
            pool.assets.0.asset_id == request.asset_out
                || pool.assets.1.asset_id == request.asset_out,
            "Invalid asset out"
        );
        expect!(
            !pool.assets.0.balance.is_zero() && !pool.assets.1.balance.is_zero(),
            "Pool is empty"
        );
        let first_in = pool.assets.0.asset_id == request.asset_in;
        let (in_balance, out_balance) = if first_in {
            (&mut pool.assets.0.balance, &mut pool.assets.1.balance)
        } else {
            (&mut pool.assets.1.balance, &mut pool.assets.0.balance)
        };

        let (amount_in, amount_out) = match request.amount {
            SwapRequestAmount::ExactIn(amount_in) => {
                expect!(!amount_in.is_zero(), "Amount must be greater than 0");
                let amount_out = u128::from_le_bytes(
                    *(U256::from(amount_in.get()) * U256::from(out_balance.get())
                        / (U256::from(in_balance.get()) + U256::from(amount_in.get())))
                    .to_le_bytes()
                    .first_chunk()
                    .unwrap(),
                );
                (amount_in, TokenAmount::new(amount_out))
            }
            SwapRequestAmount::ExactOut(amount_out) => {
                expect!(!amount_out.is_zero(), "Amount must be greater than 0");
                expect!(
                    amount_out < *out_balance,
                    "Amount must be less than out balance"
                );
                let amount_in = u128::from_le_bytes(
                    *((U256::from(in_balance.get()) * U256::from(amount_out.get()))
                        / (U256::from(out_balance.get()) - U256::from(amount_out.get())))
                    .saturating_add(&U256::ONE)
                    .to_le_bytes()
                    .first_chunk()
                    .unwrap(),
                );
                (TokenAmount::new(amount_in), amount_out)
            }
        };
        *in_balance = in_balance.checked_add(amount_in).expect("Overflow");
        *out_balance = out_balance.checked_sub(amount_out).expect("Underflow");
        SwapResponse {
            amount_in,
            amount_out,
            protocol_fees: ProtocolFees::default(),
        }
    }
}

#[near]
impl TestDex {
    #[init]
    #[payable]
    pub fn new() -> Self {
        expect!(
            matches!(env::caller(), Caller::Direct(_)),
            "This method can only be called directly, not in a transfer call"
        );
        Self {
            pools: LookupMap::new(StorageKey::Pools),
            pool_counter: 0,
        }
    }

    #[payable]
    #[result_serializer(borsh)]
    pub fn create_pool(
        &mut self,
        #[serializer(borsh)]
        #[allow(unused_mut)]
        mut attached_assets: HashMap<AssetId, TokenAmount>,
        #[serializer(borsh)] args: Vec<u8>,
    ) -> DexCallResponse {
        expect!(
            let Caller::Direct(caller_id) = env::caller(),
            "This method can only be called directly, not in a transfer call"
        );
        let Ok(CreatePoolArgs { assets }) = near_sdk::borsh::from_slice(&args) else {
            near_sdk::env::panic_str("Invalid args");
        };
        expect!(assets.0 != assets.1, "Assets must be different");

        let pool_id = self.pool_counter;
        self.pool_counter = self
            .pool_counter
            .checked_add(1)
            .expect("Pool counter overflow");

        let storage_usage_before = near_sdk::env::storage_usage();
        let old_pool_with_same_id = self.pools.insert(
            pool_id,
            SimplePool {
                assets: (
                    AssetWithBalance {
                        asset_id: assets.0.clone(),
                        balance: TokenAmount::ZERO,
                    },
                    AssetWithBalance {
                        asset_id: assets.1,
                        balance: TokenAmount::ZERO,
                    },
                ),
                owner_id: caller_id.clone(),
            },
        );
        expect!(
            old_pool_with_same_id.is_none(),
            "Pool with same id somehow already exists"
        );

        self.pools.flush();
        let storage_usage_after = near_sdk::env::storage_usage();
        let storage_cost = near_sdk::env::storage_byte_cost().saturating_mul(
            (storage_usage_after as u128)
                .checked_sub(storage_usage_before as u128)
                .expect("Can't possibly be lower after inserting"),
        );

        let attached_near = NearToken::from_yoctonear(
            attached_assets
                .remove(&AssetId::Near)
                .expect("Near should be attached for storage")
                .get(),
        );
        expect!(
            attached_near >= storage_cost,
            "Not enough near attached for storage. Required: {storage_cost}, attached: {attached_near}"
        );
        expect!(
            attached_assets.is_empty(),
            "No assets other than NEAR should be attached"
        );

        let response = CreatePoolResponse { pool_id };
        DexCallResponse {
            asset_withdraw_requests: if let Some(leftover) = attached_near.checked_sub(storage_cost)
            {
                vec![AssetWithdrawRequest {
                    asset_id: AssetId::Near,
                    amount: TokenAmount::new(leftover.as_yoctonear()),
                    withdrawal_type: AssetWithdrawalType::ToInternalUserBalance(caller_id),
                }]
            } else {
                vec![]
            },
            add_storage_deposit: storage_cost,
            response: near_sdk::borsh::to_vec(&response).expect("Failed to serialize response"),
            protocol_fees: ProtocolFees::default(),
        }
    }

    #[payable]
    #[result_serializer(borsh)]
    pub fn add_liquidity(
        &mut self,
        #[allow(unused_mut)]
        #[serializer(borsh)]
        mut attached_assets: HashMap<AssetId, TokenAmount>,
        #[serializer(borsh)] args: Vec<u8>,
    ) -> DexCallResponse {
        expect!(
            let Caller::Direct(caller_id) = env::caller(),
            "This method can only be called directly, not in a transfer call"
        );
        let Ok(AddLiquidityArgs { pool_id }) = near_sdk::borsh::from_slice(&args) else {
            near_sdk::env::panic_str("Invalid args");
        };
        let Some(pool) = self.pools.get_mut(&pool_id) else {
            panic!("Pool not found");
        };
        expect!(
            pool.owner_id == caller_id,
            "Only pool owner can add liquidity"
        );
        let asset_1_amount = attached_assets
            .remove(&pool.assets.0.asset_id)
            .expect("Asset 1 not found");
        let asset_2_amount = attached_assets
            .remove(&pool.assets.1.asset_id)
            .expect("Asset 2 not found");
        expect!(
            attached_assets.is_empty(),
            "No assets other than the two pool assets should be attached"
        );
        pool.assets.0.balance = pool
            .assets
            .0
            .balance
            .checked_add(asset_1_amount)
            .expect("Overflow");
        pool.assets.1.balance = pool
            .assets
            .1
            .balance
            .checked_add(asset_2_amount)
            .expect("Overflow");

        #[near(serializers=[borsh])]
        struct AddLiquidityResponse;
        let response = AddLiquidityResponse;
        DexCallResponse {
            response: near_sdk::borsh::to_vec(&response).expect("Failed to serialize response"),
            ..Default::default()
        }
    }

    #[payable]
    #[result_serializer(borsh)]
    pub fn remove_liquidity(
        &mut self,
        #[serializer(borsh)] attached_assets: HashMap<AssetId, TokenAmount>,
        #[serializer(borsh)] args: Vec<u8>,
    ) -> DexCallResponse {
        expect!(
            let Caller::Direct(caller_id) = env::caller(),
            "This method can only be called directly, not in a transfer call"
        );
        let Ok(RemoveLiquidityArgs {
            pool_id,
            assets_to_remove,
        }) = near_sdk::borsh::from_slice(&args)
        else {
            near_sdk::env::panic_str("Invalid args");
        };
        expect!(attached_assets.is_empty(), "No assets should be attached");
        let Some(pool) = self.pools.get_mut(&pool_id) else {
            panic!("Pool not found");
        };
        expect!(
            pool.owner_id == caller_id,
            "Only pool owner can remove liquidity"
        );
        pool.assets.0.balance = pool
            .assets
            .0
            .balance
            .checked_sub(assets_to_remove.0)
            .expect("Not enough balance for asset 1 withdrawal");
        pool.assets.1.balance = pool
            .assets
            .1
            .balance
            .checked_sub(assets_to_remove.1)
            .expect("Not enough balance for asset 2 withdrawal");

        #[near(serializers=[borsh])]
        struct RemoveLiquidityResponse;
        let response = RemoveLiquidityResponse;
        DexCallResponse {
            asset_withdraw_requests: vec![
                AssetWithdrawRequest {
                    asset_id: pool.assets.0.asset_id.clone(),
                    amount: assets_to_remove.0,
                    withdrawal_type: AssetWithdrawalType::ToInternalUserBalance(
                        pool.owner_id.clone(),
                    ),
                },
                AssetWithdrawRequest {
                    asset_id: pool.assets.1.asset_id.clone(),
                    amount: assets_to_remove.1,
                    withdrawal_type: AssetWithdrawalType::ToInternalUserBalance(
                        pool.owner_id.clone(),
                    ),
                },
            ],
            response: near_sdk::borsh::to_vec(&response).expect("Failed to serialize response"),
            ..Default::default()
        }
    }

    #[result_serializer(borsh)]
    pub fn get_pool(&self, #[serializer(borsh)] pool_id: PoolId) -> Option<&SimplePool> {
        self.pools.get(&pool_id)
    }
}
