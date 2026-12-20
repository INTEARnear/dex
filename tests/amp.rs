use crate::common::*;

use amp_dex_types::{
    AddLiquidityArgs, AmpDexEvent, Amplification, AssetIndex, AssetWithBalance, CreatePoolArgs,
    ExchangePrices, FULL_FEE_DISCOUNT, FULL_FEE_FRACTION, FULL_ROUTE_FRACTION, FeeFraction,
    FeePayoutType, FeeReceiver, GetLiquidityPositionArgs, GetPendingFeesArgs, GetPoolArgs,
    GetPoolSharesArgs, INITIAL_SHARES, NewPoolRateSource, PROTOCOL_FEE_RECEIVER_ID, PoolId,
    PoolRateSource, PoolView, Price, PricesRequest, PricesResponse, ProviderShares,
    RegisterLiquidityArgs, RemoveLiquidityArgs, RouteFraction, SetAmplificationArgs, SetFeeArgs,
    SetFixedPriceArgs, SetLiquidityFeePayoutArgs, SetOracleKeyArgs, SwapArgs, SwapRoute,
    TokenAmount, WithdrawFeesArgs,
};
use intear_dex_common::{AssetId, DexId, SwapRequestAmount};
use intear_dex_types::{
    AccountOrDexId, DexEventData, FeeDiscount, Operation, OperationsFeeDiscount,
    ProtocolFeeOracleRequest, ProtocolFeeRoute, ProtocolFeeSwap, SignedFeeDiscount,
    StakingContract, SwapOperationAmount, TraderFeeDiscount, UnsignedOracleResponse,
    WithdrawAmount,
};
use near_crypto::{KeyType, SecretKey};
use near_sdk::serde_json::json;
use near_sdk::{
    AccountId, NearToken,
    base64::{Engine, prelude::BASE64_STANDARD},
    json_types::{Base58CryptoHash, Base64VecU8, U128},
};
use near_workspaces::network::Sandbox;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::{Account, Contract, Worker};
use std::collections::HashMap;

/// ft1 is rated as NEAR, ft2 as USDC, and ft3 as XAUT
const NEAR_DECIMALS: u8 = 24;
const USDC_DECIMALS: u8 = 6;
const XAUT_DECIMALS: u8 = 6;

fn near(amount: u128) -> u128 {
    amount * 10u128.pow(u32::from(NEAR_DECIMALS))
}

fn usdc(amount: u128) -> u128 {
    amount * 10u128.pow(u32::from(USDC_DECIMALS))
}

fn xaut(amount: u128) -> u128 {
    amount * 10u128.pow(u32::from(XAUT_DECIMALS))
}

async fn dex_view<T: near_sdk::borsh::BorshDeserialize>(
    dex_engine_contract: &Contract,
    dex_id: &DexId,
    method: &str,
    args: Vec<u8>,
) -> T {
    let result = dex_engine_contract
        .view("dex_view")
        .args_json(json!({
            "dex_id": dex_id,
            "method": method,
            "args": BASE64_STANDARD.encode(args),
        }))
        .await
        .unwrap();
    near_sdk::borsh::from_slice(&result.json::<Base64VecU8>().unwrap().0).unwrap()
}

async fn get_pool(dex_engine_contract: &Contract, dex_id: &DexId, pool_id: PoolId) -> PoolView {
    dex_view::<Option<PoolView>>(
        dex_engine_contract,
        dex_id,
        "get_pool",
        near_sdk::borsh::to_vec(&GetPoolArgs { pool_id }).unwrap(),
    )
    .await
    .unwrap()
}

async fn get_pool_shares(
    dex_engine_contract: &Contract,
    dex_id: &DexId,
    pool_id: PoolId,
    account_id: &AccountId,
) -> Option<ProviderShares> {
    dex_view::<Vec<Option<ProviderShares>>>(
        dex_engine_contract,
        dex_id,
        "get_pool_shares",
        near_sdk::borsh::to_vec(&GetPoolSharesArgs {
            pool_ids: vec![pool_id],
            account_id: account_id.clone(),
        })
        .unwrap(),
    )
    .await[0]
}

async fn get_pending_fees(
    dex_engine_contract: &Contract,
    dex_id: &DexId,
    account_id: &AccountId,
    asset_id: &AssetId,
) -> u128 {
    dex_view::<HashMap<AssetId, TokenAmount>>(
        dex_engine_contract,
        dex_id,
        "get_pending_fees",
        near_sdk::borsh::to_vec(&GetPendingFeesArgs {
            account_id: account_id.clone(),
            asset_ids: vec![asset_id.clone()],
        })
        .unwrap(),
    )
    .await[asset_id]
        .get()
}

/// The amp events in the `dex_events_borsh` logs of the transaction
fn amp_events(result: &ExecutionFinalResult) -> Vec<AmpDexEvent> {
    result
        .logs()
        .into_iter()
        .filter_map(|log| log.strip_prefix("EVENT_JSON:"))
        .map(|log| near_sdk::serde_json::from_str::<near_sdk::serde_json::Value>(log).unwrap())
        .filter(|outer| outer["standard"] == "inteardex" && outer["event"] == "dex_events_borsh")
        .flat_map(|outer| {
            let compressed = BASE64_STANDARD
                .decode(outer["data"].as_str().unwrap())
                .unwrap();
            near_sdk::borsh::from_slice::<Vec<DexEventData>>(
                &lz4_flex::decompress_size_prepended(&compressed).unwrap(),
            )
            .unwrap()
        })
        .map(|dex_event| near_sdk::borsh::from_slice(&dex_event.event).unwrap())
        .collect()
}

async fn inner_balance(
    dex_engine_contract: &Contract,
    of: AccountOrDexId,
    asset_id: &AssetId,
) -> u128 {
    get_inner_asset_balance(dex_engine_contract, of, asset_id.clone())
        .await
        .unwrap()
        .map_or(0, |balance| balance.0)
}

/// Prices of the requested assets on exchanges, as the oracle responds with them
fn prices(exchanges: &[(&str, &[&str])]) -> PricesResponse {
    PricesResponse {
        exchanges: exchanges
            .iter()
            .map(|(exchange, prices)| ExchangePrices {
                exchange: exchange.to_string(),
                prices: prices.iter().map(|price| price.parse().unwrap()).collect(),
            })
            .collect(),
    }
}

/// Prices of NEAR and USDC that agree, with NEAR at 3.748 USDC on all of them
fn agreeing_prices() -> PricesResponse {
    prices(&[
        ("binance", &["3.75", "1.0005"]),
        ("kraken", &["3.748", "1"]),
        ("okx", &["3.7518", "1.001"]),
    ])
}

fn dex_call(
    dex_id: &DexId,
    method: &str,
    args: Vec<u8>,
    attached_assets: &[(AssetId, u128)],
) -> Operation {
    Operation::DexCall {
        dex_id: dex_id.clone(),
        method: method.to_string(),
        args: Base64VecU8(args),
        attached_assets: attached_assets
            .iter()
            .map(|(asset_id, amount)| (asset_id.clone(), TokenAmount::new(*amount)))
            .collect(),
    }
}

async fn execute_operations(
    account: &Account,
    dex_engine_contract: &Contract,
    operations: Vec<Operation>,
) -> ExecutionFinalResult {
    account
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": operations,
        }))
        .transact()
        .await
        .unwrap()
}

/// Deposit `amount` of an FT that the deployer has to the engine balance of `account`
async fn deposit_ft(
    dex_engine_contract: &Contract,
    deployer: &Account,
    ft: &Contract,
    account: &Account,
    amount: u128,
) {
    if account.id() != deployer.id() {
        let result = deployer
            .call(ft.id(), "ft_transfer")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": account.id(),
                "amount": U128(amount),
            }))
            .transact()
            .await
            .unwrap();
        assert_success(&result).unwrap();
    }
    let result = account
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

async fn deposit_near(dex_engine_contract: &Contract, account: &Account, amount: NearToken) {
    let result = account
        .call(dex_engine_contract.id(), "deposit_near")
        .max_gas()
        .deposit(amount)
        .args_json(json!({}))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
}

struct AmpTest {
    context: TestContext,
    dex_id: DexId,
    oracle_key: SecretKey,
    near_asset_id: AssetId,
    usdc_asset_id: AssetId,
}

/// Add an oracle key that `fee_receiver` pays for, which takes requests for a fee of 0 in ft1, ft2
/// and ft3
async fn create_free_oracle_key(context: &TestContext, fee_receiver: &Account) -> SecretKey {
    let oracle_key = create_oracle_key(
        &context.dex_engine_contract,
        fee_receiver,
        KeyType::ED25519,
        NearToken::from_near(2),
    )
    .await;
    let result = set_oracle_fees(
        &context.dex_engine_contract,
        fee_receiver,
        &oracle_key,
        &[&context.ft1, &context.ft2, &context.ft3].map(|ft| (AssetId::Nep141(ft.id().clone()), 0)),
    )
    .await;
    assert_success(&result).unwrap();
    oracle_key
}

/// The engine with an amp dex that the deployer owns, and an oracle key whose fees, of 0, the
/// deployer takes
async fn setup_amp() -> AmpTest {
    let wasms = get_compiled_wasms().await;
    let context = setup_test_environment_with_config(TestSetupConfig {
        dex: Some(DexSetupConfig {
            id: "amp".to_string(),
            code: wasms.amp_dex_wasm.clone(),
            init_method: Some(("new".to_string(), vec![])),
        }),
        register_assets_for_all: true,
        ft_storage_deposit_for_all: true,
    })
    .await;
    let dex_id = DexId {
        deployer: context.deployer.id().clone(),
        id: "amp".to_string(),
    };
    let oracle_key = create_free_oracle_key(&context, &context.deployer).await;
    deposit_near(
        &context.dex_engine_contract,
        &context.deployer,
        NearToken::from_near(20),
    )
    .await;
    AmpTest {
        near_asset_id: AssetId::Nep141(context.ft1.id().clone()),
        usdc_asset_id: AssetId::Nep141(context.ft2.id().clone()),
        context,
        dex_id,
        oracle_key,
    }
}

impl AmpTest {
    fn create_pool_args(&self, fee: FeeFraction, liquidity: (u128, u128)) -> CreatePoolArgs {
        CreatePoolArgs {
            assets: (self.near_asset_id.clone(), self.usdc_asset_id.clone()),
            decimals: (NEAR_DECIMALS, USDC_DECIMALS),
            amplification: Amplification::new(100),
            rate_source: NewPoolRateSource::Oracle(oracle_key_handle(&self.oracle_key)),
            fee,
            initial_liquidity: (TokenAmount::new(liquidity.0), TokenAmount::new(liquidity.1)),
            creator_fee_payout_type: FeePayoutType::KeepBoth,
        }
    }

    /// The deployer creates a pool with `liquidity` that it deposits first
    async fn create_pool(&self, args: CreatePoolArgs) -> PoolId {
        let TestContext {
            dex_engine_contract,
            deployer,
            ft1,
            ft2,
            ft3,
            ..
        } = &self.context;
        let liquidity = (
            args.initial_liquidity.0.get(),
            args.initial_liquidity.1.get(),
        );
        let ft_of = |asset_id: &AssetId| {
            [ft1, ft2, ft3]
                .into_iter()
                .find(|ft| AssetId::Nep141(ft.id().clone()) == *asset_id)
                .unwrap()
        };
        deposit_ft(
            dex_engine_contract,
            deployer,
            ft_of(&args.assets.0),
            deployer,
            liquidity.0,
        )
        .await;
        deposit_ft(
            dex_engine_contract,
            deployer,
            ft_of(&args.assets.1),
            deployer,
            liquidity.1,
        )
        .await;
        let pool_id = PoolId::new(
            dex_view(dex_engine_contract, &self.dex_id, "get_pool_count", vec![]).await,
        );
        let result = execute_operations(
            deployer,
            dex_engine_contract,
            vec![dex_call(
                &self.dex_id,
                "create_pool",
                near_sdk::borsh::to_vec(&args).unwrap(),
                &[
                    (AssetId::Near, NearToken::from_millinear(50).as_yoctonear()),
                    (args.assets.0.clone(), liquidity.0),
                    (args.assets.1.clone(), liquidity.1),
                ],
            )],
        )
        .await;
        assert_success(&result).unwrap();
        pool_id
    }

    /// Run `operations` of `account` after a request to the test's oracle for the prices of the
    /// assets of the pool, for its fee of 0 in the first, which it responds to with `prices`
    async fn execute_with_prices(
        &self,
        account: &Account,
        pool_id: PoolId,
        prices: &PricesResponse,
        operations: Vec<Operation>,
    ) -> ExecutionFinalResult {
        let TestContext {
            sandbox,
            dex_engine_contract,
            ..
        } = &self.context;
        let pool = get_pool(dex_engine_contract, &self.dex_id, pool_id).await;
        let request = near_sdk::borsh::to_vec(&pool.prices_request()).unwrap();
        let oracle_request = Operation::OracleRequest {
            oracle_key: oracle_key_handle(&self.oracle_key),
            dex_id: self.dex_id.clone(),
            request: Base64VecU8(request.clone()),
            fee: (pool.assets.0.asset_id.clone(), TokenAmount::new(0)),
            swap: None,
            rescue_address: None,
        };
        let operations = [vec![oracle_request], operations].concat();
        let waiting = account
            .call(dex_engine_contract.id(), "execute_operations")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "operations": operations,
            }))
            .transact_async()
            .await
            .unwrap();
        let nonces = waiting_for_oracle_request(sandbox, &[&waiting], &request).await;
        let outcome = oracle_respond(
            sandbox,
            dex_engine_contract,
            &self.oracle_key,
            &request,
            near_sdk::borsh::to_vec(prices).unwrap(),
            nonces,
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
        waiting.await.unwrap()
    }

    /// Swap in one pool, with operations that ask `oracle_key` for the prices of the pool first,
    /// which it responds to with `prices`
    #[allow(clippy::too_many_arguments)]
    async fn swap_with_prices(
        &self,
        trader: &Account,
        pool_id: PoolId,
        oracle_key: &SecretKey,
        prices: &PricesResponse,
        asset_in: &AssetId,
        amount: SwapRequestAmount,
        fee_discount: Option<SignedFeeDiscount>,
    ) -> ExecutionFinalResult {
        let pool = get_pool(&self.context.dex_engine_contract, &self.dex_id, pool_id).await;
        let asset_out = if *asset_in == pool.assets.0.asset_id {
            &pool.assets.1.asset_id
        } else {
            &pool.assets.0.asset_id
        };
        self.swap_on_routes(
            trader,
            SwapArgs::single_pool(pool_id),
            oracle_key,
            prices,
            asset_in,
            asset_out,
            amount,
            fee_discount,
        )
        .await
    }

    /// Swap on `swap_args.routes`, with operations that ask `oracle_key` for the prices of their
    /// pools first, which it responds to with `prices`
    #[allow(clippy::too_many_arguments)]
    async fn swap_on_routes(
        &self,
        trader: &Account,
        swap_args: SwapArgs,
        oracle_key: &SecretKey,
        prices: &PricesResponse,
        asset_in: &AssetId,
        asset_out: &AssetId,
        amount: SwapRequestAmount,
        fee_discount: Option<SignedFeeDiscount>,
    ) -> ExecutionFinalResult {
        swap_on_routes(
            &self.context.sandbox,
            &self.context.dex_engine_contract,
            &self.dex_id,
            trader,
            swap_args,
            oracle_key,
            0,
            prices,
            asset_in,
            asset_out,
            amount,
            fee_discount,
        )
        .await
    }
}

/// Swap on `swap_args.routes` of `dex_id`, with operations that ask `oracle_key` for the prices of
/// their pools first, for its fee of `oracle_fee` of the asset in, which it responds to
/// with `prices`, and `fee_discount` for the operations
#[allow(clippy::too_many_arguments)]
async fn swap_on_routes(
    sandbox: &Worker<Sandbox>,
    dex_engine_contract: &Contract,
    dex_id: &DexId,
    trader: &Account,
    swap_args: SwapArgs,
    oracle_key: &SecretKey,
    oracle_fee: u128,
    prices: &PricesResponse,
    asset_in: &AssetId,
    asset_out: &AssetId,
    amount: SwapRequestAmount,
    fee_discount: Option<SignedFeeDiscount>,
) -> ExecutionFinalResult {
    let mut route_pools = Vec::new();
    for pool_id in swap_args.routes.iter().flat_map(|route| &route.pool_ids) {
        route_pools.push(get_pool(dex_engine_contract, dex_id, *pool_id).await);
    }
    let request = near_sdk::borsh::to_vec(&PricesRequest::of_pools(
        route_pools
            .iter()
            .map(|pool| (&pool.assets.0.asset_id, &pool.assets.1.asset_id)),
    ))
    .unwrap();
    let waiting = trader
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [
                Operation::OracleRequest {
                    oracle_key: oracle_key_handle(oracle_key),
                    dex_id: dex_id.clone(),
                    request: Base64VecU8(request.clone()),
                    fee: (asset_in.clone(), TokenAmount::new(oracle_fee)),
                    swap: None,
                    rescue_address: None,
                },
                Operation::SwapSimple {
                    dex_id: dex_id.clone(),
                    message: Base64VecU8(near_sdk::borsh::to_vec(&swap_args).unwrap()),
                    asset_in: asset_in.clone(),
                    asset_out: asset_out.clone(),
                    amount: SwapOperationAmount::Amount(amount),
                    constraint: None,
                    quote_improvement_fee: None,
                },
            ],
            "fee_discount": fee_discount,
        }))
        .transact_async()
        .await
        .unwrap();
    let nonces = waiting_for_oracle_request(sandbox, &[&waiting], &request).await;
    let outcome = oracle_respond(
        sandbox,
        dex_engine_contract,
        oracle_key,
        &request,
        near_sdk::borsh::to_vec(prices).unwrap(),
        nonces,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    waiting.await.unwrap()
}

/// What `near_amount` is worth in USDC at `price`, rounded down
fn usdc_at(price: Price, near_amount: u128) -> u128 {
    // In two steps, since the product doesn't fit in u128
    near_amount / 10u128.pow(12) * price.units() / 10u128.pow(24)
}

/// The amount after the fees of a pool whose fees are `fee_fractions`, each rounded down
fn after_fees(amount: u128, fee_fractions: &[u128]) -> u128 {
    amount
        - fee_fractions
            .iter()
            .map(|fraction| amount * fraction / 1_000_000)
            .sum::<u128>()
}

#[tokio::test]
async fn test_amp_swaps_at_oracle_price() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        user2,
        ft1,
        ft2,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.1% to the pool, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let fee_fractions = [600, 400];
    let liquidity = (near(1_000_000), usdc(3_750_000));

    // Only the owner of the dex creates pools
    deposit_near(dex_engine_contract, user1, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, liquidity.0).await;
    deposit_ft(dex_engine_contract, deployer, ft2, user1, liquidity.1).await;
    let result = execute_operations(
        user1,
        dex_engine_contract,
        vec![dex_call(
            dex_id,
            "create_pool",
            near_sdk::borsh::to_vec(&test.create_pool_args(fee, liquidity)).unwrap(),
            &[
                (AssetId::Near, NearToken::from_millinear(50).as_yoctonear()),
                (near_asset_id.clone(), liquidity.0),
                (usdc_asset_id.clone(), liquidity.1),
            ],
        )],
    )
    .await;
    assert!(format!("{result:?}").contains("Only the owner of the dex can create pools"));

    let pool_id = test
        .create_pool(test.create_pool_args(fee, liquidity))
        .await;
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool.assets.0.balance, TokenAmount::new(liquidity.0));
    assert_eq!(pool.assets.1.balance, TokenAmount::new(liquidity.1));
    assert_eq!(pool.decimals, (NEAR_DECIMALS, USDC_DECIMALS));
    assert_eq!(pool.amplification, Amplification::new(100));
    let oracle_rate_source = |last_price: Price| PoolRateSource::Oracle {
        key: oracle_key_handle(&test.oracle_key),
        last_price,
    };
    assert_eq!(pool.rate_source, oracle_rate_source(Price::from_units(0)));
    assert_eq!(pool.fee, fee);
    assert_eq!(
        get_pool_shares(dex_engine_contract, dex_id, pool_id, deployer.id()).await,
        Some(INITIAL_SHARES)
    );

    // Swaps need the oracle's prices
    let result = execute_operations(
        user1,
        dex_engine_contract,
        vec![Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap()),
            asset_in: near_asset_id.clone(),
            asset_out: usdc_asset_id.clone(),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                near(10),
            ))),
            constraint: None,
            quote_improvement_fee: None,
        }],
    )
    .await;
    assert!(format!("{result:?}").contains("must start with an oracle request of the prices of"));

    // A swap rates the pool at the median of the prices, so a balanced pool trades close to it
    let user1_balance = async |asset_id: &AssetId| {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            asset_id,
        )
        .await
    };
    let near_in = near(100);
    let usdc_before = user1_balance(usdc_asset_id).await;
    let median_price = agreeing_prices()
        .median_price(&pool.prices_request(), near_asset_id, usdc_asset_id)
        .unwrap();
    let expected_usdc_out = pool
        .rated(median_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_in, &fee_fractions)),
        )
        .get();
    // Simulations take the response that the oracle would give, which nothing checks
    let simulate = async |oracle_response: Option<UnsignedOracleResponse>| {
        dex_engine_contract
            .view("simulate_swap_simple")
            .args_json(json!({
                "dex_id": dex_id,
                "message": Base64VecU8(near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap()),
                "trader": user1.id(),
                "asset_in": near_asset_id,
                "asset_out": usdc_asset_id,
                "amount": SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
                "oracle_response": oracle_response,
            }))
            .await
    };
    let unsigned_response = |oracle_key: &SecretKey| UnsignedOracleResponse {
        oracle_key: oracle_key_handle(oracle_key),
        request: Base64VecU8(near_sdk::borsh::to_vec(&pool.prices_request()).unwrap()),
        response: Base64VecU8(near_sdk::borsh::to_vec(&agreeing_prices()).unwrap()),
    };
    let simulated = simulate(Some(unsigned_response(&test.oracle_key)))
        .await
        .unwrap()
        .json::<(U128, U128)>()
        .unwrap();
    assert_eq!(simulated, (U128(near_in), U128(expected_usdc_out)));
    for oracle_response in [
        None,
        Some(unsigned_response(&SecretKey::from_random(KeyType::ED25519))),
    ] {
        let error = simulate(oracle_response).await.unwrap_err();
        assert!(
            format!("{error:?}").contains("must start with an oracle request of the prices of"),
            "{error:?}"
        );
    }
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    assert_eq!(
        user1_balance(usdc_asset_id).await,
        usdc_before + expected_usdc_out
    );
    // What it's worth at the price, less 0.1% of fees, give or take a little for the curve
    let usdc_worth = |near_amount: u128| usdc_at(median_price, near_amount);
    let worth_after_fees = usdc_worth(near_in) * 999 / 1000;
    assert!(expected_usdc_out.abs_diff(worth_after_fees) < worth_after_fees / 10_000);
    let swap_prices = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::Swap { price, .. } => Some(price),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(swap_prices, vec![median_price]);
    // Indexers see the price that the pool was last rated at in its updates
    let updated_prices = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::PoolUpdated { pool, .. } => Some(pool.rate_source),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updated_prices, vec![oracle_rate_source(median_price)]);
    let pool_after_swap = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(
        pool_after_swap.rate_source,
        oracle_rate_source(median_price)
    );
    // The creator's fee is held for it, out of the pool's balance
    assert_eq!(
        pool_after_swap.assets.0.balance,
        TokenAmount::new(liquidity.0 + after_fees(near_in, &fee_fractions))
    );
    assert_eq!(
        pool_after_swap.assets.1.balance,
        TokenAmount::new(liquidity.1 - expected_usdc_out)
    );
    assert_eq!(
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id
        )
        .await,
        near_in * 400 / 1_000_000
    );

    // Swaps are denied if the prices of exchanges are more than 0.5% apart, there are less than 3
    // exchanges, or an exchange doesn't price every requested asset
    for (prices, error) in [
        (
            prices(&[
                ("binance", &["3.75", "1"]),
                ("kraken", &["3.7688", "1"]),
                ("okx", &["3.76", "1"]),
            ]),
            "Prices of exchanges are more than 0.5% apart: from 3.75 to 3.7688",
        ),
        (
            prices(&[("binance", &["3.75", "1"]), ("okx", &["3.75", "1"])]),
            "Oracle has prices of 2 exchanges, but at least 3 are needed",
        ),
        (
            prices(&[
                ("binance", &["3.75", "1"]),
                ("kraken", &["3.75"]),
                ("okx", &["3.75", "1"]),
            ]),
            "Oracle has 1 prices of kraken, but 2 assets were requested",
        ),
    ] {
        let near_before = user1_balance(near_asset_id).await;
        let result = test
            .swap_with_prices(
                user1,
                pool_id,
                &test.oracle_key,
                &prices,
                near_asset_id,
                SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
                None,
            )
            .await;
        assert!(format!("{result:?}").contains(error), "{result:?}");
        assert_eq!(user1_balance(near_asset_id).await, near_before);
    }
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id).await,
        pool_after_swap
    );

    // Exact out takes what the curve needs at the median price, with the fees on top
    let near_out = near(50);
    let near_before = user1_balance(near_asset_id).await;
    let usdc_before = user1_balance(usdc_asset_id).await;
    let expected_usdc_in = pool_after_swap
        .rated(median_price)
        .exact_out_amount_in(
            AssetIndex::Second,
            TokenAmount::new(near_out),
            pool.swap_fees().total(),
        )
        .get();
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            usdc_asset_id,
            SwapRequestAmount::ExactOut(TokenAmount::new(near_out)),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    assert_eq!(user1_balance(near_asset_id).await, near_before + near_out);
    assert_eq!(
        user1_balance(usdc_asset_id).await,
        usdc_before - expected_usdc_in
    );
    let worth_with_fees = usdc_worth(near_out) * 1000 / 999;
    assert!(expected_usdc_in.abs_diff(worth_with_fees) < worth_with_fees / 10_000);

    // The prices of another oracle aren't the pool's
    let other_oracle_key = create_free_oracle_key(&test.context, user2).await;
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &other_oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert!(format!("{result:?}").contains("must start with an oracle request of the prices of"));

    // The owner changes the amplification and the oracle
    for (method, args, error) in [
        (
            "set_amplification",
            near_sdk::borsh::to_vec(&SetAmplificationArgs {
                pool_id,
                amplification: Amplification::new(1_000),
            })
            .unwrap(),
            "Only the owner of the dex can set the amplification",
        ),
        (
            "set_oracle_key",
            near_sdk::borsh::to_vec(&SetOracleKeyArgs {
                pool_id,
                oracle_key: oracle_key_handle(&other_oracle_key),
            })
            .unwrap(),
            "Only the owner of the dex can set the oracle key",
        ),
    ] {
        let result = execute_operations(
            user1,
            dex_engine_contract,
            vec![dex_call(dex_id, method, args.clone(), &[])],
        )
        .await;
        assert!(format!("{result:?}").contains(error));
        let result = execute_operations(
            deployer,
            dex_engine_contract,
            vec![dex_call(dex_id, method, args, &[])],
        )
        .await;
        assert_success(&result).unwrap();
    }
    let result = execute_operations(
        deployer,
        dex_engine_contract,
        vec![dex_call(
            dex_id,
            "set_amplification",
            near_sdk::borsh::to_vec(&SetAmplificationArgs {
                pool_id,
                amplification: Amplification::new(1_000_001),
            })
            .unwrap(),
            &[],
        )],
    )
    .await;
    assert!(format!("{result:?}").contains("Amplification must be from 1 to 1000000"));
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool.amplification, Amplification::new(1_000));
    // The pool keeps the price that the oracle it had last rated it at
    assert_eq!(
        pool.rate_source,
        PoolRateSource::Oracle {
            key: oracle_key_handle(&other_oracle_key),
            last_price: median_price,
        }
    );
    let usdc_before = user1_balance(usdc_asset_id).await;
    let expected_usdc_out = pool
        .rated(median_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_in, &fee_fractions)),
        )
        .get();
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &other_oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    assert_eq!(
        user1_balance(usdc_asset_id).await,
        usdc_before + expected_usdc_out
    );
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert!(format!("{result:?}").contains("must start with an oracle request of the prices of"));
}

#[tokio::test]
async fn test_amp_fees_and_liquidity() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        user2,
        ft1,
        ft2,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.3% to the pool, of which the protocol takes 40%
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let pool_id = test
        .create_pool(test.create_pool_args(FeeFraction::new(3_000), liquidity))
        .await;

    // user2 provides a third of the liquidity, in the ratio of the pool, which pays no fees
    deposit_near(dex_engine_contract, user2, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user2, liquidity.0 / 2).await;
    deposit_ft(dex_engine_contract, deployer, ft2, user2, liquidity.1 / 2).await;
    let result = test
        .execute_with_prices(
            user2,
            pool_id,
            &agreeing_prices(),
            vec![
                dex_call(
                    dex_id,
                    "register_liquidity",
                    near_sdk::borsh::to_vec(&RegisterLiquidityArgs { pool_id }).unwrap(),
                    &[(AssetId::Near, NearToken::from_millinear(10).as_yoctonear())],
                ),
                dex_call(
                    dex_id,
                    "add_liquidity",
                    near_sdk::borsh::to_vec(&AddLiquidityArgs {
                        pool_id,
                        min_shares_received: None,
                    })
                    .unwrap(),
                    &[
                        (near_asset_id.clone(), liquidity.0 / 2),
                        (usdc_asset_id.clone(), liquidity.1 / 2),
                    ],
                ),
            ],
        )
        .await;
    assert_success(&result).unwrap();
    let added = amp_events(&result)
        .into_iter()
        .find_map(|event| match event {
            AmpDexEvent::LiquidityAdded {
                minted_shares,
                fees_breakdown,
                ..
            } => Some((minted_shares, fees_breakdown)),
            _ => None,
        })
        .unwrap();
    let (user2_shares, deposit_fees) = added;
    assert!(INITIAL_SHARES.get() / 2 - user2_shares.get() < INITIAL_SHARES.get() / 1_000_000);
    assert!(deposit_fees.0.is_empty(), "{deposit_fees:?}");
    assert_eq!(
        get_pool_shares(dex_engine_contract, dex_id, pool_id, user2.id()).await,
        Some(user2_shares)
    );
    // user2 takes its fees in USDC, and the creator keeps them in the asset they're paid in
    let result = execute_operations(
        user2,
        dex_engine_contract,
        vec![dex_call(
            dex_id,
            "set_liquidity_fee_payout",
            near_sdk::borsh::to_vec(&SetLiquidityFeePayoutArgs {
                pool_id,
                payout_type: FeePayoutType::ConvertToSecondAsset,
            })
            .unwrap(),
            &[(AssetId::Near, NearToken::from_millinear(10).as_yoctonear())],
        )],
    )
    .await;
    assert_success(&result).unwrap();

    let near_in = near(1_000);
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near_in).await;
    let pool_before_swap = get_pool(dex_engine_contract, dex_id, pool_id).await;
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    let pool_fee = near_in * 1_800 / 1_000_000;
    let protocol_fee = near_in * 1_200 / 1_000_000;
    assert_eq!(
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id
        )
        .await,
        protocol_fee
    );
    let swaps = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::Swap { fees_breakdown, .. } => Some(fees_breakdown),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [fees_breakdown] = swaps.as_slice() else {
        panic!("Expected one swap: {swaps:#?}");
    };
    let fee_taken = |receiver: &FeeReceiver, asset_id: &AssetId| {
        fees_breakdown
            .iter()
            .find_map(|(fee_receiver, fee_asset_id, amount)| {
                (fee_receiver == receiver && fee_asset_id == asset_id).then_some(amount.get())
            })
            .unwrap()
    };
    assert_eq!(
        fee_taken(&FeeReceiver::Protocol, near_asset_id),
        protocol_fee
    );
    // user2 has a third of the shares, and converted its third of the pool fee to USDC at about
    // the median price, which the pool kept the rest of
    let user2_fee_in_near = pool_fee - fee_taken(&FeeReceiver::Pool, near_asset_id);
    let user2_fee_in_usdc = fee_taken(&FeeReceiver::Pool, usdc_asset_id);
    let user2_part_of_shares =
        user2_shares.get() as f64 / pool_before_swap.total_shares.get() as f64;
    assert!(
        (user2_fee_in_near as f64 / (pool_fee as f64 * user2_part_of_shares) - 1.0).abs() < 1e-9
    );
    let median_price = agreeing_prices()
        .median_price(
            &pool_before_swap.prices_request(),
            near_asset_id,
            usdc_asset_id,
        )
        .unwrap();
    let user2_fee_worth = usdc_at(median_price, user2_fee_in_near);
    assert!(user2_fee_in_usdc <= user2_fee_worth);
    assert!(user2_fee_in_usdc >= user2_fee_worth * 999 / 1000);
    let liquidity_position = async |account: &Account| {
        dex_view::<Option<amp_dex_types::LiquidityPositionView>>(
            dex_engine_contract,
            dex_id,
            "get_liquidity_position",
            near_sdk::borsh::to_vec(&GetLiquidityPositionArgs {
                pool_id,
                account_id: account.id().clone(),
            })
            .unwrap(),
        )
        .await
        .unwrap()
    };
    let user2_position = liquidity_position(user2).await;
    assert_eq!(user2_position.uncollected_fees.0, TokenAmount::ZERO);
    assert!(
        user2_position
            .uncollected_fees
            .1
            .get()
            .abs_diff(user2_fee_in_usdc)
            <= 1
    );

    // The creator keeps its two thirds of the pool fee in NEAR, and fees don't mint shares
    let deployer_position = liquidity_position(deployer).await;
    let deployer_part_of_shares =
        INITIAL_SHARES.get() as f64 / pool_before_swap.total_shares.get() as f64;
    assert!(
        (deployer_position.uncollected_fees.0.get() as f64
            / (pool_fee as f64 * deployer_part_of_shares)
            - 1.0)
            .abs()
            < 1e-9
    );
    assert_eq!(deployer_position.uncollected_fees.1, TokenAmount::ZERO);
    let pool_after_swap = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool_after_swap.total_shares, pool_before_swap.total_shares);

    // user2 takes its liquidity out to its wallet, and its fees to its balance on the engine
    let wallet_balance = async |ft: &Contract| {
        ft.view("ft_balance_of")
            .args_json(json!({ "account_id": user2.id() }))
            .await
            .unwrap()
            .json::<U128>()
            .unwrap()
            .0
    };
    let wallet_before = (wallet_balance(ft1).await, wallet_balance(ft2).await);
    let usdc_before = inner_balance(
        dex_engine_contract,
        AccountOrDexId::Account(user2.id().clone()),
        usdc_asset_id,
    )
    .await;
    let result = execute_operations(
        user2,
        dex_engine_contract,
        vec![
            dex_call(
                dex_id,
                "remove_liquidity",
                near_sdk::borsh::to_vec(&RemoveLiquidityArgs {
                    pool_id,
                    shares_to_remove: None,
                    min_assets_received: None,
                })
                .unwrap(),
                &[],
            ),
            dex_call(
                dex_id,
                "withdraw_fees",
                near_sdk::borsh::to_vec(&WithdrawFeesArgs {
                    assets: vec![near_asset_id.clone(), usdc_asset_id.clone()],
                })
                .unwrap(),
                &[],
            ),
        ],
    )
    .await;
    assert_success(&result).unwrap();
    let removed = amp_events(&result)
        .into_iter()
        .find_map(|event| match event {
            AmpDexEvent::LiquidityRemoved {
                removed_amount_0,
                removed_amount_1,
                burned_shares,
                ..
            } => Some((
                removed_amount_0.get(),
                removed_amount_1.get(),
                burned_shares,
            )),
            _ => None,
        })
        .unwrap();
    assert_eq!(removed.2, user2_shares);
    let user2_part_of_shares =
        user2_shares.get() as f64 / pool_after_swap.total_shares.get() as f64;
    for (removed_amount, balance) in [
        (removed.0, pool_after_swap.assets.0.balance.get()),
        (removed.1, pool_after_swap.assets.1.balance.get()),
    ] {
        assert!(
            (removed_amount as f64 / (balance as f64 * user2_part_of_shares) - 1.0).abs() < 1e-9
        );
    }
    assert_eq!(wallet_balance(ft1).await, wallet_before.0 + removed.0);
    assert_eq!(wallet_balance(ft2).await, wallet_before.1 + removed.1);
    assert_eq!(
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user2.id().clone()),
            usdc_asset_id,
        )
        .await,
        usdc_before + user2_position.uncollected_fees.1.get()
    );
    assert_eq!(
        get_pool_shares(dex_engine_contract, dex_id, pool_id, user2.id()).await,
        Some(ProviderShares::ZERO)
    );
}

#[tokio::test]
async fn test_amp_add_liquidity_in_any_ratio() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user2,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.3% to the pool, of which the protocol takes 40%
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let pool_id = test
        .create_pool(test.create_pool_args(FeeFraction::new(3_000), liquidity))
        .await;

    // user2 deposits only NEAR, a tenth of the pool's
    let near_in = liquidity.0 / 10;
    deposit_near(dex_engine_contract, user2, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user2, near_in).await;
    let operations = vec![
        dex_call(
            dex_id,
            "register_liquidity",
            near_sdk::borsh::to_vec(&RegisterLiquidityArgs { pool_id }).unwrap(),
            &[(AssetId::Near, NearToken::from_millinear(10).as_yoctonear())],
        ),
        dex_call(
            dex_id,
            "add_liquidity",
            near_sdk::borsh::to_vec(&AddLiquidityArgs {
                pool_id,
                min_shares_received: Some(ProviderShares::new(1)),
            })
            .unwrap(),
            &[(near_asset_id.clone(), near_in)],
        ),
    ];

    // A pool that an oracle rates needs its prices
    let result = execute_operations(user2, dex_engine_contract, operations.clone()).await;
    assert!(
        format!("{:?}", result.into_result().unwrap_err())
            .contains("Calls on these pools must start with an oracle request")
    );

    let result = test
        .execute_with_prices(user2, pool_id, &agreeing_prices(), operations)
        .await;
    assert_success(&result).unwrap();
    let (added, minted_shares, new_total, fees_breakdown) = amp_events(&result)
        .into_iter()
        .find_map(|event| match event {
            AmpDexEvent::LiquidityAdded {
                added_amount_0,
                added_amount_1,
                minted_shares,
                new_total_asset_0,
                fees_breakdown,
                ..
            } => Some((
                (added_amount_0.get(), added_amount_1.get()),
                minted_shares,
                new_total_asset_0.get(),
                fees_breakdown.0,
            )),
            _ => None,
        })
        .unwrap();
    let fees_of = |receiver: &FeeReceiver| {
        fees_breakdown
            .iter()
            .filter(|(fee_receiver, _, _)| fee_receiver == receiver)
            .map(|(_, asset_id, amount)| (asset_id.clone(), amount.get()))
            .collect::<Vec<_>>()
    };
    // Half the fee on about half of the deposit that's over the pool's ratio, and on what's
    // under it of USDC
    let protocol_fees = fees_of(&FeeReceiver::Protocol);
    let protocol_near_fee = protocol_fees
        .iter()
        .find_map(|(asset_id, amount)| (asset_id == near_asset_id).then_some(*amount))
        .unwrap();
    let expected_near_fee = near_in / 2 * 1_200 / 1_000_000 / 2;
    assert!(
        protocol_near_fee.abs_diff(expected_near_fee) < expected_near_fee / 20,
        "{protocol_near_fee} {expected_near_fee}"
    );
    assert!(
        protocol_fees
            .iter()
            .any(|(asset_id, amount)| asset_id == usdc_asset_id && *amount > 0)
    );
    assert_eq!(
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id
        )
        .await,
        protocol_near_fee
    );
    assert!(!fees_of(&FeeReceiver::Pool).is_empty());

    assert_eq!(added, (near_in, 0));
    assert_eq!(
        get_pool_shares(dex_engine_contract, dex_id, pool_id, user2.id()).await,
        Some(minted_shares)
    );
    // Worth a little less than a twentieth of the pool, the half of a tenth of its NEAR that's
    // in the pool's ratio, and the half swapped into it after fees and price impact
    let twentieth = INITIAL_SHARES.get() / 20;
    assert!(minted_shares.get() < twentieth);
    assert!(minted_shares.get() > twentieth / 100 * 99);
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool.assets.0.balance.get(), new_total);
    assert_eq!(
        pool.total_shares.get(),
        INITIAL_SHARES.get() + minted_shares.get()
    );
}

#[tokio::test]
async fn test_amp_set_fee() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let near_asset_id = &test.near_asset_id;
    let fee = FeeFraction::new(1_000);
    let pool_id = test
        .create_pool(test.create_pool_args(fee, (near(1_000_000), usdc(3_750_000))))
        .await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near(1_000)).await;

    // Only the owner changes the fee, to less than 100%
    let new_fee = FeeFraction::new(3_000);
    let set_fee = async |account: &Account, fee: FeeFraction| {
        execute_operations(
            account,
            dex_engine_contract,
            vec![dex_call(
                dex_id,
                "set_fee",
                near_sdk::borsh::to_vec(&SetFeeArgs { pool_id, fee }).unwrap(),
                &[],
            )],
        )
        .await
    };
    let result = set_fee(user1, new_fee).await;
    assert!(format!("{result:?}").contains("Only the owner of the dex can set the fee"));
    let result = set_fee(deployer, FULL_FEE_FRACTION).await;
    assert!(format!("{result:?}").contains("The fee must be less than 100%"));
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id).await.fee,
        fee
    );
    let result = set_fee(deployer, new_fee).await;
    assert_success(&result).unwrap();
    let updated_fees = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::PoolUpdated { pool, .. } => Some(pool.fee),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updated_fees, vec![new_fee]);
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id).await.fee,
        new_fee
    );

    // Swaps pay the new fee, of which the protocol takes 40%
    let near_in = near(100);
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    assert_eq!(
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id
        )
        .await,
        near_in * 1_200 / 1_000_000
    );
}

#[tokio::test]
async fn test_amp_swaps_pay_the_oracle() {
    let test = setup_amp().await;
    let TestContext {
        sandbox,
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ft2,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.1% to the pool, of which the protocol takes 40%
    let fee_fractions = [600, 400];
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let pool_id = test
        .create_pool(test.create_pool_args(FeeFraction::new(1_000), liquidity))
        .await;
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    let median_price = agreeing_prices()
        .median_price(&pool.prices_request(), near_asset_id, usdc_asset_id)
        .unwrap();

    // The oracle takes a fee in either asset of the pool, which the deployer receives
    let oracle_near_fee = near(1) / 1_000;
    let result = set_oracle_fees(
        dex_engine_contract,
        deployer,
        &test.oracle_key,
        &[
            (near_asset_id.clone(), oracle_near_fee),
            (usdc_asset_id.clone(), usdc(3) / 1_000),
        ],
    )
    .await;
    assert_success(&result).unwrap();
    let near_in = near(100);
    let result = deployer
        .call(ft1.id(), "ft_transfer")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "receiver_id": user1.id(),
            "amount": U128(near_in * 2),
        }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let oracle_near_fees = async || {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(deployer.id().clone()),
            near_asset_id,
        )
        .await
    };
    let wallet_balance = async |ft: &Contract| {
        ft.view("ft_balance_of")
            .args_json(json!({ "account_id": user1.id() }))
            .await
            .unwrap()
            .json::<U128>()
            .unwrap()
            .0
    };
    // user1 sends NEAR to swap what the oracle's fee leaves of it for at least `min_usdc_out`
    let swap_deposit = async |min_usdc_out: u128| {
        let request = near_sdk::borsh::to_vec(&pool.prices_request()).unwrap();
        let operations = vec![
            Operation::OracleRequest {
                oracle_key: oracle_key_handle(&test.oracle_key),
                dex_id: dex_id.clone(),
                request: Base64VecU8(request.clone()),
                fee: (near_asset_id.clone(), TokenAmount::new(oracle_near_fee)),
                swap: None,
                rescue_address: None,
            },
            Operation::SwapSimple {
                dex_id: dex_id.clone(),
                message: Base64VecU8(
                    near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap(),
                ),
                asset_in: near_asset_id.clone(),
                asset_out: usdc_asset_id.clone(),
                amount: SwapOperationAmount::EntireBalanceIn,
                constraint: Some(TokenAmount::new(min_usdc_out)),
                quote_improvement_fee: None,
            },
            Operation::Withdraw {
                asset_id: usdc_asset_id.clone(),
                amount: WithdrawAmount::PreviousSwapOutput,
                to: None,
                rescue_address: None,
            },
        ];
        let waiting = user1
            .call(ft1.id(), "ft_transfer_call")
            .max_gas()
            .deposit(NearToken::from_yoctonear(1))
            .args_json(json!({
                "receiver_id": dex_engine_contract.id(),
                "amount": U128(near_in),
                "msg": near_sdk::serde_json::to_string(&operations).unwrap(),
            }))
            .transact_async()
            .await
            .unwrap();
        let nonces = waiting_for_oracle_request(sandbox, &[&waiting], &request).await;
        let outcome = oracle_respond(
            sandbox,
            dex_engine_contract,
            &test.oracle_key,
            &request,
            near_sdk::borsh::to_vec(&agreeing_prices()).unwrap(),
            nonces,
        )
        .await;
        assert_gas_key_call_success(&outcome).unwrap();
        executed(sandbox, waiting).await
    };

    // The swap is of the deposit after the oracle's fee, which the pool's fees are parts of
    let near_after_oracle_fee = near_in - oracle_near_fee;
    let expected_usdc_out = pool
        .rated(median_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_after_oracle_fee, &fee_fractions)),
        )
        .get();
    let oracle_near_fees_before = oracle_near_fees().await;
    let (near_before, usdc_before) = (wallet_balance(ft1).await, wallet_balance(ft2).await);
    let result = swap_deposit(expected_usdc_out).await;
    assert_success(&result).unwrap();
    assert_eq!(wallet_balance(ft1).await, near_before - near_in);
    assert_eq!(wallet_balance(ft2).await, usdc_before + expected_usdc_out);
    assert_eq!(
        oracle_near_fees().await,
        oracle_near_fees_before + oracle_near_fee
    );
    assert!(amp_events(&result).into_iter().all(|event| {
        match event {
            AmpDexEvent::Swap {
                amount_in,
                fees_breakdown,
                ..
            } => {
                amount_in == TokenAmount::new(near_after_oracle_fee)
                    && fees_breakdown
                        .iter()
                        .all(|(receiver, _, _)| !matches!(receiver, FeeReceiver::Oracle(_)))
            }
            _ => true,
        }
    }));
    let pool_after_swap = get_pool(dex_engine_contract, dex_id, pool_id).await;

    // A swap that gets less than it asks for takes nothing from the pool, but the oracle
    // responded to it, so it keeps its fee, and the rest of the deposit goes back
    let (near_before, usdc_before) = (wallet_balance(ft1).await, wallet_balance(ft2).await);
    let result = swap_deposit(expected_usdc_out).await;
    assert!(
        format!("{result:?}").contains("Operations after the oracle request failed"),
        "{result:?}"
    );
    assert_eq!(wallet_balance(ft1).await, near_before - oracle_near_fee);
    assert_eq!(wallet_balance(ft2).await, usdc_before);
    assert_eq!(
        oracle_near_fees().await,
        oracle_near_fees_before + oracle_near_fee * 2
    );
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id).await,
        pool_after_swap
    );
}

/// The fee discount signed by `signer` for the amp dex `dex_id`
#[tokio::test]
async fn test_amp_fixed_price_pool() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.1% to the pool, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let fee_fractions = [600, 400];
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let fixed_price = agreeing_prices()
        .median_price(
            &PricesRequest::of_pools([(near_asset_id, usdc_asset_id)]),
            near_asset_id,
            usdc_asset_id,
        )
        .unwrap();

    // A fixed price is more than 0
    let result = execute_operations(
        deployer,
        dex_engine_contract,
        vec![dex_call(
            dex_id,
            "create_pool",
            near_sdk::borsh::to_vec(&CreatePoolArgs {
                rate_source: NewPoolRateSource::Fixed(Price::from_units(0)),
                ..test.create_pool_args(fee, liquidity)
            })
            .unwrap(),
            &[],
        )],
    )
    .await;
    assert!(format!("{result:?}").contains("The fixed price must be greater than 0"));

    let pool_id = test
        .create_pool(CreatePoolArgs {
            rate_source: NewPoolRateSource::Fixed(fixed_price),
            ..test.create_pool_args(fee, liquidity)
        })
        .await;
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool.rate_source, PoolRateSource::Fixed(fixed_price));

    // Swaps are rated at the fixed price, without an oracle request
    let user1_balance = async |asset_id: &AssetId| {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            asset_id,
        )
        .await
    };
    let near_in = near(100);
    deposit_near(dex_engine_contract, user1, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near_in).await;
    let usdc_before = user1_balance(usdc_asset_id).await;
    let expected_usdc_out = pool
        .rated(fixed_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_in, &fee_fractions)),
        )
        .get();
    let result = execute_operations(
        user1,
        dex_engine_contract,
        vec![Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap()),
            asset_in: near_asset_id.clone(),
            asset_out: usdc_asset_id.clone(),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                near_in,
            ))),
            constraint: None,
            quote_improvement_fee: None,
        }],
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(
        user1_balance(usdc_asset_id).await,
        usdc_before + expected_usdc_out
    );
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id)
            .await
            .rate_source,
        PoolRateSource::Fixed(fixed_price)
    );

    // A message from while dexes took fee discounts has one after the routes, which is ignored, so
    // the swap pays the fees
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near_in).await;
    let protocol_fees = async || {
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id,
        )
        .await
    };
    let protocol_fees_before = protocol_fees().await;
    let routes = SwapArgs::single_pool(pool_id).routes;
    let message = [
        near_sdk::borsh::to_vec(&routes).unwrap(),
        near_sdk::borsh::to_vec(&(
            1u8,
            &routes,
            near_asset_id,
            usdc_asset_id,
            Some(user1.id()),
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            FULL_FEE_DISCOUNT,
            u64::MAX,
            vec![0u8; 64],
        ))
        .unwrap(),
    ]
    .concat();
    let result = execute_operations(
        user1,
        dex_engine_contract,
        vec![Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: Base64VecU8(message),
            asset_in: near_asset_id.clone(),
            asset_out: usdc_asset_id.clone(),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                near_in,
            ))),
            constraint: None,
            quote_improvement_fee: None,
        }],
    )
    .await;
    assert_success(&result).unwrap();
    assert!(protocol_fees().await > protocol_fees_before);

    // A pool with a fixed price has no oracle to change
    let result = execute_operations(
        deployer,
        dex_engine_contract,
        vec![dex_call(
            dex_id,
            "set_oracle_key",
            near_sdk::borsh::to_vec(&SetOracleKeyArgs {
                pool_id,
                oracle_key: oracle_key_handle(&test.oracle_key),
            })
            .unwrap(),
            &[],
        )],
    )
    .await;
    assert!(format!("{result:?}").contains("The pool has a fixed price, not an oracle"));
}

#[tokio::test]
async fn test_amp_set_fixed_price() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    // 0.1% to the pool, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let fee_fractions = [600, 400];
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let fixed_price = agreeing_prices()
        .median_price(
            &PricesRequest::of_pools([(near_asset_id, usdc_asset_id)]),
            near_asset_id,
            usdc_asset_id,
        )
        .unwrap();
    let pool_id = test
        .create_pool(CreatePoolArgs {
            rate_source: NewPoolRateSource::Fixed(fixed_price),
            ..test.create_pool_args(fee, liquidity)
        })
        .await;
    let oracle_pool_id = test
        .create_pool(test.create_pool_args(fee, liquidity))
        .await;

    // Only the owner changes the price of a pool with a fixed price, to more than 0
    let new_price = Price::from_units(fixed_price.units() * 1_001 / 1_000);
    let set_fixed_price = async |account: &Account, pool_id: PoolId, price: Price| {
        execute_operations(
            account,
            dex_engine_contract,
            vec![dex_call(
                dex_id,
                "set_fixed_price",
                near_sdk::borsh::to_vec(&SetFixedPriceArgs { pool_id, price }).unwrap(),
                &[],
            )],
        )
        .await
    };
    let result = set_fixed_price(user1, pool_id, new_price).await;
    assert!(format!("{result:?}").contains("Only the owner of the dex can set the fixed price"));
    let result = set_fixed_price(deployer, pool_id, Price::from_units(0)).await;
    assert!(format!("{result:?}").contains("The fixed price must be greater than 0"));
    let result = set_fixed_price(deployer, oracle_pool_id, new_price).await;
    assert!(format!("{result:?}").contains("The pool has an oracle, not a fixed price"));
    assert_eq!(
        get_pool(dex_engine_contract, dex_id, pool_id)
            .await
            .rate_source,
        PoolRateSource::Fixed(fixed_price)
    );
    let result = set_fixed_price(deployer, pool_id, new_price).await;
    assert_success(&result).unwrap();
    let updated_rate_sources = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::PoolUpdated { pool, .. } => Some(pool.rate_source),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updated_rate_sources, vec![PoolRateSource::Fixed(new_price)]);
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    assert_eq!(pool.rate_source, PoolRateSource::Fixed(new_price));

    // Swaps are rated at the new price
    let near_in = near(100);
    deposit_near(dex_engine_contract, user1, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near_in).await;
    let user1_usdc = async || {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            usdc_asset_id,
        )
        .await
    };
    let usdc_before = user1_usdc().await;
    let expected_usdc_out = pool
        .rated(new_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_in, &fee_fractions)),
        )
        .get();
    let result = execute_operations(
        user1,
        dex_engine_contract,
        vec![Operation::SwapSimple {
            dex_id: dex_id.clone(),
            message: Base64VecU8(near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap()),
            asset_in: near_asset_id.clone(),
            asset_out: usdc_asset_id.clone(),
            amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                near_in,
            ))),
            constraint: None,
            quote_improvement_fee: None,
        }],
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(user1_usdc().await, usdc_before + expected_usdc_out);
}

#[tokio::test]
async fn test_amp_fee_discount() {
    let test = setup_amp().await;
    let TestContext {
        sandbox,
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    let liquidity = (near(1_000_000), usdc(3_750_000));
    let pool_id = test
        .create_pool(test.create_pool_args(FeeFraction::new(10_000), liquidity))
        .await;
    let fee_discount_signer = SecretKey::from_seed(KeyType::ED25519, "fee-discount-signer");
    let result = set_fee_discount_signer(dex_engine_contract, Some(&fee_discount_signer)).await;
    assert_success(&result).unwrap();

    let near_in = near(100);
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near_in * 3).await;
    let chain_id = sandbox.status().await.unwrap().chain_id;
    let signed = |discount: FeeDiscount| {
        sign_fee_discount(
            discount,
            &fee_discount_signer,
            &chain_id,
            dex_engine_contract.id(),
        )
    };
    let expiration_block_height = sandbox.view_block().await.unwrap().height() + 1_000;

    // A discount for other operations doesn't work, which the engine checks before the oracle
    // request
    let result = user1
        .call(dex_engine_contract.id(), "execute_operations")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "operations": [Operation::OracleRequest {
                oracle_key: oracle_key_handle(&test.oracle_key),
                dex_id: dex_id.clone(),
                request: Base64VecU8(b"prices".to_vec()),
                fee: (near_asset_id.clone(), TokenAmount::new(0)),
                swap: None,
                rescue_address: None,
            }],
            "fee_discount": signed(FeeDiscount::ForOperations(OperationsFeeDiscount {
                operations_hash: operations_hash(&[]),
                trader_id: None,
                fee_discount: FULL_FEE_DISCOUNT,
                expiration_block_height,
            })),
        }))
        .transact()
        .await
        .unwrap();
    assert!(format!("{result:?}").contains("Fee discount is for other operations"));

    // The full discount waives the pool and protocol fees of the swap that runs once the oracle
    // responds
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;
    let usdc_before = inner_balance(
        dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        usdc_asset_id,
    )
    .await;
    let result = test
        .swap_with_prices(
            user1,
            pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
            Some(signed(FeeDiscount::ForTrader(TraderFeeDiscount {
                trader_id: user1.id().clone(),
                fee_discount: FULL_FEE_DISCOUNT,
                expiration_block_height,
            }))),
        )
        .await;
    assert_success(&result).unwrap();
    let expected_usdc_out = pool
        .rated(
            agreeing_prices()
                .median_price(&pool.prices_request(), near_asset_id, usdc_asset_id)
                .unwrap(),
        )
        .exact_in_amount_out(AssetIndex::First, TokenAmount::new(near_in))
        .get();
    assert_eq!(
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            usdc_asset_id,
        )
        .await,
        usdc_before + expected_usdc_out
    );
    assert_eq!(
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            near_asset_id
        )
        .await,
        0
    );
}

#[tokio::test]
async fn test_amp_routes() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        user2,
        ft1,
        ft3,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    let xaut_asset_id = &AssetId::Nep141(ft3.id().clone());
    // 0.1% to the pool, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let fee_fractions = [600, 400];
    let near_usdc_liquidity = (near(1_000_000), usdc(3_750_000));
    let big_pool_id = test
        .create_pool(test.create_pool_args(fee, near_usdc_liquidity))
        .await;
    let small_pool_id = test
        .create_pool(
            test.create_pool_args(fee, (near_usdc_liquidity.0 / 4, near_usdc_liquidity.1 / 4)),
        )
        .await;
    let xaut_pool_id = test
        .create_pool(CreatePoolArgs {
            assets: (usdc_asset_id.clone(), xaut_asset_id.clone()),
            decimals: (USDC_DECIMALS, XAUT_DECIMALS),
            ..test.create_pool_args(fee, (usdc(4_000_000), xaut(1_000)))
        })
        .await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near(1_000)).await;
    let user1_balance = async |asset_id: &AssetId| {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            asset_id,
        )
        .await
    };
    let route = |fraction: u32, pool_ids: &[PoolId]| SwapRoute {
        fraction: RouteFraction::new(fraction),
        pool_ids: pool_ids.to_vec(),
    };
    let swap = async |routes: Vec<SwapRoute>,
                      prices: &PricesResponse,
                      asset_out: &AssetId,
                      amount: SwapRequestAmount| {
        test.swap_on_routes(
            user1,
            SwapArgs { routes },
            &test.oracle_key,
            prices,
            near_asset_id,
            asset_out,
            amount,
            None,
        )
        .await
    };

    // A swap splits its amount between routes, and the first one also swaps what the rounding of
    // the fractions leaves
    let near_in = near(100) + 1;
    let big_pool = get_pool(dex_engine_contract, dex_id, big_pool_id).await;
    let small_pool = get_pool(dex_engine_contract, dex_id, small_pool_id).await;
    let median_price = agreeing_prices()
        .median_price(&big_pool.prices_request(), near_asset_id, usdc_asset_id)
        .unwrap();
    let expected_usdc_out = big_pool
        .rated(median_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near(80) + 1, &fee_fractions)),
        )
        .get()
        + small_pool
            .rated(median_price)
            .exact_in_amount_out(
                AssetIndex::First,
                TokenAmount::new(after_fees(near(20), &fee_fractions)),
            )
            .get();
    let (near_before, usdc_before) = (
        user1_balance(near_asset_id).await,
        user1_balance(usdc_asset_id).await,
    );
    let result = swap(
        vec![
            route(800_000, &[big_pool_id]),
            route(200_000, &[small_pool_id]),
        ],
        &agreeing_prices(),
        usdc_asset_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(user1_balance(near_asset_id).await, near_before - near_in);
    assert_eq!(
        user1_balance(usdc_asset_id).await,
        usdc_before + expected_usdc_out
    );
    let updated_pool_ids = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::PoolUpdated { pool_id, .. } => Some(pool_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updated_pool_ids, vec![big_pool_id, small_pool_id]);

    // One oracle response prices every pool of a route through many pools, with the prices of
    // their assets in the order the pools have them
    let route_request = PricesRequest {
        asset_ids: vec![
            near_asset_id.clone(),
            usdc_asset_id.clone(),
            xaut_asset_id.clone(),
        ],
    };
    let route_prices = prices(&[
        ("binance", &["3.75", "1.0005", "4000"]),
        ("kraken", &["3.748", "1", "3998"]),
        ("okx", &["3.7518", "1.001", "4001"]),
    ]);
    let near_price = route_prices
        .median_price(&route_request, near_asset_id, usdc_asset_id)
        .unwrap();
    let usdc_price = route_prices
        .median_price(&route_request, usdc_asset_id, xaut_asset_id)
        .unwrap();
    let near_to_xaut = || vec![route(1_000_000, &[big_pool_id, xaut_pool_id])];

    // Exact in swaps the output of each pool in the next one
    let near_in = near(100);
    let big_pool = get_pool(dex_engine_contract, dex_id, big_pool_id).await;
    let xaut_pool = get_pool(dex_engine_contract, dex_id, xaut_pool_id).await;
    let usdc_between = big_pool
        .rated(near_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(near_in, &fee_fractions)),
        )
        .get();
    let expected_xaut_out = xaut_pool
        .rated(usdc_price)
        .exact_in_amount_out(
            AssetIndex::First,
            TokenAmount::new(after_fees(usdc_between, &fee_fractions)),
        )
        .get();
    let (near_before, xaut_before) = (
        user1_balance(near_asset_id).await,
        user1_balance(xaut_asset_id).await,
    );
    let result = swap(
        near_to_xaut(),
        &route_prices,
        xaut_asset_id,
        SwapRequestAmount::ExactIn(TokenAmount::new(near_in)),
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(user1_balance(near_asset_id).await, near_before - near_in);
    assert_eq!(
        user1_balance(xaut_asset_id).await,
        xaut_before + expected_xaut_out
    );
    // About 100 NEAR at 3.748 USDC, less 0.1% of fees in each pool, at 3998 USDC per XAUT
    assert!(expected_xaut_out.abs_diff(93_560) < 10);
    let swaps = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::Swap {
                pool_id,
                amount_out,
                price,
                ..
            } => Some((pool_id, amount_out.get(), price)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        swaps,
        vec![
            (big_pool_id, usdc_between, near_price),
            (xaut_pool_id, expected_xaut_out, usdc_price),
        ]
    );

    // Exact out swaps from the last pool back, each one getting what the next one puts in
    let xaut_out = xaut(1) / 10;
    let big_pool = get_pool(dex_engine_contract, dex_id, big_pool_id).await;
    let xaut_pool = get_pool(dex_engine_contract, dex_id, xaut_pool_id).await;
    let usdc_between = xaut_pool.rated(usdc_price).exact_out_amount_in(
        AssetIndex::First,
        TokenAmount::new(xaut_out),
        xaut_pool.swap_fees().total(),
    );
    let expected_near_in = big_pool
        .rated(near_price)
        .exact_out_amount_in(
            AssetIndex::First,
            usdc_between,
            big_pool.swap_fees().total(),
        )
        .get();
    let (near_before, xaut_before) = (
        user1_balance(near_asset_id).await,
        user1_balance(xaut_asset_id).await,
    );
    let result = swap(
        near_to_xaut(),
        &route_prices,
        xaut_asset_id,
        SwapRequestAmount::ExactOut(TokenAmount::new(xaut_out)),
    )
    .await;
    assert_success(&result).unwrap();
    assert_eq!(
        user1_balance(near_asset_id).await,
        near_before - expected_near_in
    );
    assert_eq!(user1_balance(xaut_asset_id).await, xaut_before + xaut_out);

    // Routes are denied if their pools ask different oracles, their fractions don't add up to
    // 100%, they don't end in the asset out, or the oracle doesn't price all of their assets
    let other_oracle_key = create_free_oracle_key(&test.context, user2).await;
    let other_oracle_pool_id = test
        .create_pool(CreatePoolArgs {
            rate_source: NewPoolRateSource::Oracle(oracle_key_handle(&other_oracle_key)),
            ..test.create_pool_args(fee, near_usdc_liquidity)
        })
        .await;
    for (routes, prices, asset_out, error) in [
        (
            vec![
                route(500_000, &[big_pool_id]),
                route(500_000, &[other_oracle_pool_id]),
            ],
            agreeing_prices(),
            usdc_asset_id,
            "Pools of a swap must ask the same oracle",
        ),
        (
            vec![
                route(800_000, &[big_pool_id]),
                route(100_000, &[small_pool_id]),
            ],
            agreeing_prices(),
            usdc_asset_id,
            "Route fractions must add up to 100%",
        ),
        (
            vec![route(1_000_000, &[big_pool_id])],
            agreeing_prices(),
            xaut_asset_id,
            "Route doesn't end in asset out",
        ),
        (
            near_to_xaut(),
            agreeing_prices(),
            xaut_asset_id,
            "Oracle has 2 prices of binance, but 3 assets were requested",
        ),
    ] {
        let near_before = user1_balance(near_asset_id).await;
        let result = swap(
            routes,
            &prices,
            asset_out,
            SwapRequestAmount::ExactIn(TokenAmount::new(near(10))),
        )
        .await;
        assert!(format!("{result:?}").contains(error), "{result:?}");
        assert_eq!(user1_balance(near_asset_id).await, near_before);
    }
}

#[tokio::test]
async fn test_amp_complex_route() {
    let test = setup_amp().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ft3,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    let xaut_asset_id = &AssetId::Nep141(ft3.id().clone());
    // 0.1% to the pool, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let fee_fractions = [600, 400];
    let create_pool = async |assets: (&AssetId, &AssetId), decimals, liquidity| {
        test.create_pool(CreatePoolArgs {
            assets: (assets.0.clone(), assets.1.clone()),
            decimals,
            ..test.create_pool_args(fee, liquidity)
        })
        .await
    };
    let near_usdc = (near_asset_id, usdc_asset_id);
    let big_pool_id = create_pool(
        near_usdc,
        (NEAR_DECIMALS, USDC_DECIMALS),
        (near(1_000_000), usdc(3_750_000)),
    )
    .await;
    let small_pool_id = create_pool(
        near_usdc,
        (NEAR_DECIMALS, USDC_DECIMALS),
        (near(250_000), usdc(937_500)),
    )
    .await;
    let usdc_xaut_pool_id = create_pool(
        (usdc_asset_id, xaut_asset_id),
        (USDC_DECIMALS, XAUT_DECIMALS),
        (usdc(4_000_000), xaut(1_000)),
    )
    .await;
    let near_xaut_pool_id = create_pool(
        (near_asset_id, xaut_asset_id),
        (NEAR_DECIMALS, XAUT_DECIMALS),
        (near(100_000), xaut(375) / 4),
    )
    .await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near(3_000)).await;
    let user1_balance = async |asset_id: &AssetId| {
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(user1.id().clone()),
            asset_id,
        )
        .await
    };
    let pool = async |pool_id| get_pool(dex_engine_contract, dex_id, pool_id).await;
    // Half to XAUT through USDC of the big pool, 30% through USDC of the small pool and the same
    // USDC/XAUT pool, and the rest directly
    let routes = vec![
        SwapRoute {
            fraction: RouteFraction::new(500_000),
            pool_ids: vec![big_pool_id, usdc_xaut_pool_id],
        },
        SwapRoute {
            fraction: RouteFraction::new(300_000),
            pool_ids: vec![small_pool_id, usdc_xaut_pool_id],
        },
        SwapRoute {
            fraction: RouteFraction::new(200_000),
            pool_ids: vec![near_xaut_pool_id],
        },
    ];
    // In the order the pools have them: NEAR, USDC, XAUT
    let route_prices = prices(&[
        ("binance", &["3.75", "1.0005", "4000"]),
        ("kraken", &["3.748", "1", "3998"]),
        ("okx", &["3.7518", "1.001", "4001"]),
    ]);
    let route_request = PricesRequest {
        asset_ids: vec![
            near_asset_id.clone(),
            usdc_asset_id.clone(),
            xaut_asset_id.clone(),
        ],
    };
    let median = |base: &AssetId, quote: &AssetId| {
        route_prices
            .median_price(&route_request, base, quote)
            .unwrap()
    };
    let (near_in_usdc, usdc_in_xaut, near_in_xaut) = (
        median(near_asset_id, usdc_asset_id),
        median(usdc_asset_id, xaut_asset_id),
        median(near_asset_id, xaut_asset_id),
    );
    // The pool after a swap of `amount_in` of its first asset for `amount_out` of its second, whose
    // pool fee goes to the creator, who keeps both assets
    let after_swap = |pool: &PoolView, amount_in: u128, amount_out: u128| PoolView {
        assets: (
            AssetWithBalance {
                balance: TokenAmount::new(
                    pool.assets.0.balance.get() + after_fees(amount_in, &fee_fractions),
                ),
                ..pool.assets.0.clone()
            },
            AssetWithBalance {
                balance: TokenAmount::new(pool.assets.1.balance.get() - amount_out),
                ..pool.assets.1.clone()
            },
        ),
        ..pool.clone()
    };
    let swap = async |amount: SwapRequestAmount| {
        test.swap_on_routes(
            user1,
            SwapArgs {
                routes: routes.clone(),
            },
            &test.oracle_key,
            &route_prices,
            near_asset_id,
            xaut_asset_id,
            amount,
            None,
        )
        .await
    };

    // Exact in swaps each route after the one before it, so the second route swaps on the USDC/XAUT
    // pool as the first left it. The first route also swaps the 2 yocto that the fractions round
    // off.
    let near_in = near(1_000) + 2;
    let (big_pool, small_pool, usdc_xaut_pool, near_xaut_pool) = (
        pool(big_pool_id).await,
        pool(small_pool_id).await,
        pool(usdc_xaut_pool_id).await,
        pool(near_xaut_pool_id).await,
    );
    let exact_in_amount_out = |pool: &PoolView, price, amount_in: u128| {
        pool.rated(price)
            .exact_in_amount_out(
                AssetIndex::First,
                TokenAmount::new(after_fees(amount_in, &fee_fractions)),
            )
            .get()
    };
    let first_route_near_in = near(500) + 2;
    let first_route_usdc = exact_in_amount_out(&big_pool, near_in_usdc, first_route_near_in);
    let first_route_xaut = exact_in_amount_out(&usdc_xaut_pool, usdc_in_xaut, first_route_usdc);
    let usdc_xaut_pool_after_first_route =
        after_swap(&usdc_xaut_pool, first_route_usdc, first_route_xaut);
    let second_route_usdc = exact_in_amount_out(&small_pool, near_in_usdc, near(300));
    let second_route_xaut = exact_in_amount_out(
        &usdc_xaut_pool_after_first_route,
        usdc_in_xaut,
        second_route_usdc,
    );
    let third_route_xaut = exact_in_amount_out(&near_xaut_pool, near_in_xaut, near(200));
    let (near_before, xaut_before) = (
        user1_balance(near_asset_id).await,
        user1_balance(xaut_asset_id).await,
    );
    let result = swap(SwapRequestAmount::ExactIn(TokenAmount::new(near_in))).await;
    assert_success(&result).unwrap();
    assert_eq!(user1_balance(near_asset_id).await, near_before - near_in);
    assert_eq!(
        user1_balance(xaut_asset_id).await,
        xaut_before + first_route_xaut + second_route_xaut + third_route_xaut
    );
    // 800 NEAR at 3.748 USDC and 3998 USDC per XAUT, and 200 at 0.0009375 XAUT, less the fees,
    // give or take a little for the curves
    let xaut_out = first_route_xaut + second_route_xaut + third_route_xaut;
    assert!(xaut_out.abs_diff(935_799) < 100);
    let swaps = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::Swap {
                pool_id,
                amount_in,
                amount_out,
                ..
            } => Some((pool_id, amount_in.get(), amount_out.get())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        swaps,
        vec![
            (big_pool_id, first_route_near_in, first_route_usdc),
            (usdc_xaut_pool_id, first_route_usdc, first_route_xaut),
            (small_pool_id, near(300), second_route_usdc),
            (usdc_xaut_pool_id, second_route_usdc, second_route_xaut),
            (near_xaut_pool_id, near(200), third_route_xaut),
        ]
    );
    // Each pool is updated once, after all routes
    let updated_pool_ids = amp_events(&result)
        .into_iter()
        .filter_map(|event| match event {
            AmpDexEvent::PoolUpdated { pool_id, .. } => Some(pool_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        updated_pool_ids,
        vec![
            big_pool_id,
            usdc_xaut_pool_id,
            small_pool_id,
            near_xaut_pool_id
        ]
    );
    let usdc_xaut_pool_after_swap = pool(usdc_xaut_pool_id).await;
    assert_eq!(
        usdc_xaut_pool_after_swap.assets,
        after_swap(
            &usdc_xaut_pool_after_first_route,
            second_route_usdc,
            second_route_xaut
        )
        .assets
    );

    // Exact out swaps each route from its last pool back, and the second route again swaps on the
    // USDC/XAUT pool as the first left it
    let xaut_out = xaut(1);
    let (big_pool, small_pool, usdc_xaut_pool, near_xaut_pool) = (
        pool(big_pool_id).await,
        pool(small_pool_id).await,
        pool(usdc_xaut_pool_id).await,
        pool(near_xaut_pool_id).await,
    );
    let exact_out_amount_in = |pool: &PoolView, price, amount_out: u128| {
        pool.rated(price)
            .exact_out_amount_in(
                AssetIndex::First,
                TokenAmount::new(amount_out),
                pool.swap_fees().total(),
            )
            .get()
    };
    let first_route_xaut = xaut_out / 2;
    let first_route_usdc = exact_out_amount_in(&usdc_xaut_pool, usdc_in_xaut, first_route_xaut);
    let first_route_near = exact_out_amount_in(&big_pool, near_in_usdc, first_route_usdc);
    let usdc_xaut_pool_after_first_route =
        after_swap(&usdc_xaut_pool, first_route_usdc, first_route_xaut);
    let second_route_usdc = exact_out_amount_in(
        &usdc_xaut_pool_after_first_route,
        usdc_in_xaut,
        xaut_out * 3 / 10,
    );
    let second_route_near = exact_out_amount_in(&small_pool, near_in_usdc, second_route_usdc);
    let third_route_near = exact_out_amount_in(&near_xaut_pool, near_in_xaut, xaut_out / 5);
    let (near_before, xaut_before) = (
        user1_balance(near_asset_id).await,
        user1_balance(xaut_asset_id).await,
    );
    let result = swap(SwapRequestAmount::ExactOut(TokenAmount::new(xaut_out))).await;
    assert_success(&result).unwrap();
    assert_eq!(user1_balance(xaut_asset_id).await, xaut_before + xaut_out);
    assert_eq!(
        user1_balance(near_asset_id).await,
        near_before - first_route_near - second_route_near - third_route_near
    );
    assert_eq!(
        pool(usdc_xaut_pool_id).await.assets,
        after_swap(
            &usdc_xaut_pool_after_first_route,
            second_route_usdc,
            xaut_out * 3 / 10
        )
        .assets
    );
}

/// Deploys the dex's code again, with `swap_code` for swaps to run, or without swap code
async fn deploy_amp_code(test: &AmpTest, swap_code: Option<&[u8]>) -> ExecutionFinalResult {
    let wasms = get_compiled_wasms().await;
    test.context
        .deployer
        .call(test.context.dex_engine_contract.id(), "deploy_dex_code")
        .max_gas()
        .deposit(NearToken::from_yoctonear(1))
        .args_json(json!({
            "last_part_of_id": test.dex_id.id,
            "code_base64": Base64VecU8(wasms.amp_dex_wasm.clone()),
            "swap_code_base64": swap_code.map(|swap_code| Base64VecU8(swap_code.to_vec())),
        }))
        .transact()
        .await
        .unwrap()
}

/// The swap code hash of the DexDeployed event of a deployment
fn deployed_swap_code_hash(result: &ExecutionFinalResult) -> Option<String> {
    let event = result
        .logs()
        .into_iter()
        .filter_map(|log| log.strip_prefix("EVENT_JSON:"))
        .map(|log| near_sdk::serde_json::from_str::<near_sdk::serde_json::Value>(log).unwrap())
        .find(|event| event["event"] == "dex_deployed")
        .unwrap();
    event["data"]["swap_code_hash"].as_str().map(str::to_string)
}

#[tokio::test]
async fn test_amp_swaps_run_the_swap_code() {
    let test = setup_amp().await;
    let wasms = get_compiled_wasms().await;
    let TestContext {
        dex_engine_contract,
        deployer,
        user1,
        ft1,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    let swap_code_view = async || {
        dex_engine_contract
            .view("dex_swap_code")
            .args_json(json!({ "dex_id": dex_id }))
            .await
            .unwrap()
            .json::<Option<Base64VecU8>>()
            .unwrap()
    };

    let result = deploy_amp_code(&test, Some(&wasms.amp_dex_swap_wasm)).await;
    assert_success(&result).unwrap();
    assert_eq!(
        deployed_swap_code_hash(&result),
        Some(String::from(&Base58CryptoHash::from(
            near_sdk::env::sha256_array(&wasms.amp_dex_swap_wasm)
        )))
    );
    assert_eq!(
        swap_code_view().await,
        Some(Base64VecU8(wasms.amp_dex_swap_wasm.clone()))
    );

    // Dex calls run the whole code, since the swap code has no other methods than swap
    let fixed_price = "3.75".parse().unwrap();
    let pool_id = test
        .create_pool(CreatePoolArgs {
            rate_source: NewPoolRateSource::Fixed(fixed_price),
            ..test.create_pool_args(FeeFraction::new(1_000), (near(1_000_000), usdc(3_750_000)))
        })
        .await;
    let pool = get_pool(dex_engine_contract, dex_id, pool_id).await;

    deposit_near(dex_engine_contract, user1, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near(300)).await;
    // What the receipt that ran the swap burnt
    let swap = async || {
        let result = execute_operations(
            user1,
            dex_engine_contract,
            vec![Operation::SwapSimple {
                dex_id: dex_id.clone(),
                message: Base64VecU8(
                    near_sdk::borsh::to_vec(&SwapArgs::single_pool(pool_id)).unwrap(),
                ),
                asset_in: near_asset_id.clone(),
                asset_out: usdc_asset_id.clone(),
                amount: SwapOperationAmount::Amount(SwapRequestAmount::ExactIn(TokenAmount::new(
                    near(100),
                ))),
                constraint: None,
                quote_improvement_fee: None,
            }],
        )
        .await;
        assert_success(&result).unwrap();
        result
            .receipt_outcomes()
            .iter()
            .find(|outcome| {
                outcome
                    .logs
                    .iter()
                    .any(|log| log.contains("\"event\":\"swap\""))
            })
            .unwrap()
            .gas_burnt
    };
    let usdc_before = inner_balance(
        dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        usdc_asset_id,
    )
    .await;
    let gas_with_swap_code = swap().await;
    let usdc_out = inner_balance(
        dex_engine_contract,
        AccountOrDexId::Account(user1.id().clone()),
        usdc_asset_id,
    )
    .await
        - usdc_before;
    assert_eq!(
        usdc_out,
        pool.rated(fixed_price)
            .exact_in_amount_out(
                AssetIndex::First,
                TokenAmount::new(after_fees(near(100), &[600, 400]))
            )
            .get()
    );

    // Translating the codes again keeps the swap code
    let result = deployer
        .call(dex_engine_contract.id(), "translate_dex_codes")
        .max_gas()
        .args_json(json!({ "dex_ids": [dex_id] }))
        .transact()
        .await
        .unwrap();
    assert_success(&result).unwrap();
    let gas_after_translation = swap().await;

    // Deploying without swap code removes it, and swaps run the whole code, which takes more
    // gas to load
    let result = deploy_amp_code(&test, None).await;
    assert_success(&result).unwrap();
    assert_eq!(deployed_swap_code_hash(&result), None);
    assert_eq!(swap_code_view().await, None);
    let gas_without_swap_code = swap().await;
    for gas in [gas_with_swap_code, gas_after_translation] {
        assert!(
            gas.as_gas() + 1_000_000_000_000 < gas_without_swap_code.as_gas(),
            "{gas} with swap code, {gas_without_swap_code} without"
        );
    }
}

/// The pool, amount in and amount out of each swap in `events`
fn swaps_of(events: &[AmpDexEvent]) -> Vec<(PoolId, u128, u128)> {
    events
        .iter()
        .filter_map(|event| match event {
            AmpDexEvent::Swap {
                pool_id,
                amount_in,
                amount_out,
                ..
            } => Some((*pool_id, amount_in.get(), amount_out.get())),
            _ => None,
        })
        .collect()
}

/// The protocol fees of the swaps and deposits in `events`, each in the asset it's paid in
fn protocol_fees_of(events: &[AmpDexEvent]) -> Vec<(AssetId, u128)> {
    events
        .iter()
        .flat_map(|event| match event {
            AmpDexEvent::Swap { fees_breakdown, .. } => fees_breakdown.as_slice(),
            AmpDexEvent::LiquidityAdded { fees_breakdown, .. } => fees_breakdown.0.as_slice(),
            _ => &[],
        })
        .filter(|(receiver, ..)| *receiver == FeeReceiver::Protocol)
        .map(|(_, asset_id, fee)| (asset_id.clone(), fee.get()))
        .collect()
}

#[tokio::test]
async fn test_amp_protocol_fees() {
    let test = setup_amp().await;
    let TestContext {
        sandbox,
        dex_engine_contract,
        deployer,
        user1,
        user2,
        user3,
        ft1,
        ft2,
        ft3,
        ..
    } = &test.context;
    let dex_id = &test.dex_id;
    let (near_asset_id, usdc_asset_id) = (&test.near_asset_id, &test.usdc_asset_id);
    let xaut_asset_id = AssetId::Nep141(ft3.id().clone());
    // 0.1% to the pools, of which the protocol takes 40%
    let fee = FeeFraction::new(1_000);
    let near_usdc_pool_id = test
        .create_pool(test.create_pool_args(fee, (near(1_000_000), usdc(3_750_000))))
        .await;
    // XAUT, which the staking contract stakes, is swapped for NEAR at a fixed price
    let near_xaut_pool_id = test
        .create_pool(CreatePoolArgs {
            assets: (near_asset_id.clone(), xaut_asset_id.clone()),
            decimals: (NEAR_DECIMALS, XAUT_DECIMALS),
            rate_source: NewPoolRateSource::Fixed("0.001".parse().unwrap()),
            ..test.create_pool_args(fee, (near(1_000_000), xaut(1_000)))
        })
        .await;
    let usdc_oracle_fee = usdc(1) / 1_000;
    let prices_request =
        near_sdk::borsh::to_vec(&PricesRequest::of_pools([(near_asset_id, usdc_asset_id)]))
            .unwrap();
    let swap_to_xaut = |pool_ids: Vec<PoolId>| ProtocolFeeSwap {
        dex_id: dex_id.clone(),
        message: Base64VecU8(
            near_sdk::borsh::to_vec(&SwapArgs {
                routes: vec![SwapRoute {
                    fraction: FULL_ROUTE_FRACTION,
                    pool_ids,
                }],
            })
            .unwrap(),
        ),
        asset_out: xaut_asset_id.clone(),
    };
    let swap_protocol_fees = |asset_id: &AssetId| {
        user3
            .call(dex_engine_contract.id(), "swap_protocol_fees")
            .max_gas()
            .args_json(json!({ "asset_id": asset_id }))
    };
    let set_usdc_oracle_fee = async |usdc_fee: u128| {
        let result = set_oracle_fees(
            dex_engine_contract,
            deployer,
            &test.oracle_key,
            &[
                (near_asset_id.clone(), 0),
                (usdc_asset_id.clone(), usdc_fee),
                (xaut_asset_id.clone(), 0),
            ],
        )
        .await;
        assert_success(&result).unwrap();
    };
    let protocol_fee_receiver_fees = async |asset_id: &AssetId| {
        get_pending_fees(
            dex_engine_contract,
            dex_id,
            &PROTOCOL_FEE_RECEIVER_ID.to_owned(),
            asset_id,
        )
        .await
    };

    // NEAR is swapped for XAUT on the pool with a fixed price, and USDC on both pools, after
    // asking the oracle for the prices of the first
    let result = set_staking_contract(
        dex_engine_contract,
        &StakingContract {
            account_id: user2.id().clone(),
            token_id: ft3.id().clone(),
        },
    )
    .await;
    assert_success(&result).unwrap();
    let result = set_protocol_fee_route(
        dex_engine_contract,
        near_asset_id,
        &ProtocolFeeRoute {
            oracle_request: None,
            swaps: vec![swap_to_xaut(vec![near_xaut_pool_id])],
        },
    )
    .await;
    assert_success(&result).unwrap();
    let result = set_protocol_fee_route(
        dex_engine_contract,
        usdc_asset_id,
        &ProtocolFeeRoute {
            oracle_request: Some(ProtocolFeeOracleRequest {
                oracle_key: oracle_key_handle(&test.oracle_key),
                dex_id: dex_id.clone(),
                request: Base64VecU8(prices_request.clone()),
            }),
            swaps: vec![swap_to_xaut(vec![near_usdc_pool_id, near_xaut_pool_id])],
        },
    )
    .await;
    assert_success(&result).unwrap();

    // The engine takes half of the protocol's part of the fees of swaps and deposits in either
    // asset, rounded down, and the protocol fee receiver of the dex keeps the rest
    deposit_near(dex_engine_contract, user1, NearToken::from_near(1)).await;
    deposit_ft(dex_engine_contract, deployer, ft1, user1, near(2_000)).await;
    deposit_ft(dex_engine_contract, deployer, ft2, user1, usdc(1_000)).await;
    let mut events = Vec::new();
    let result = test
        .swap_with_prices(
            user1,
            near_usdc_pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            near_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(near(1_000))),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    events.extend(amp_events(&result));
    let result = test
        .swap_with_prices(
            user1,
            near_usdc_pool_id,
            &test.oracle_key,
            &agreeing_prices(),
            usdc_asset_id,
            SwapRequestAmount::ExactIn(TokenAmount::new(usdc(1_000))),
            None,
        )
        .await;
    assert_success(&result).unwrap();
    events.extend(amp_events(&result));
    let result = test
        .execute_with_prices(
            user1,
            near_usdc_pool_id,
            &agreeing_prices(),
            vec![
                dex_call(
                    dex_id,
                    "register_liquidity",
                    near_sdk::borsh::to_vec(&RegisterLiquidityArgs {
                        pool_id: near_usdc_pool_id,
                    })
                    .unwrap(),
                    &[(AssetId::Near, NearToken::from_millinear(10).as_yoctonear())],
                ),
                dex_call(
                    dex_id,
                    "add_liquidity",
                    near_sdk::borsh::to_vec(&AddLiquidityArgs {
                        pool_id: near_usdc_pool_id,
                        min_shares_received: None,
                    })
                    .unwrap(),
                    &[(near_asset_id.clone(), near(1_000))],
                ),
            ],
        )
        .await;
    assert_success(&result).unwrap();
    let deposit_events = amp_events(&result);
    assert!(!protocol_fees_of(&deposit_events).is_empty());
    events.extend(deposit_events);
    let mut engine_protocol_fees = HashMap::from([
        (near_asset_id.clone(), 0),
        (usdc_asset_id.clone(), 0),
        (xaut_asset_id.clone(), 0),
    ]);
    let mut dex_protocol_fees = HashMap::<AssetId, u128>::new();
    for (asset_id, protocol_fee) in protocol_fees_of(&events) {
        *engine_protocol_fees.get_mut(&asset_id).unwrap() += protocol_fee / 2;
        *dex_protocol_fees.entry(asset_id).or_default() += protocol_fee - protocol_fee / 2;
    }
    assert!(engine_protocol_fees[near_asset_id] > 0 && engine_protocol_fees[usdc_asset_id] > 0);
    assert_eq!(
        get_protocol_fee_balances(dex_engine_contract).await,
        engine_protocol_fees
    );
    for asset_id in [near_asset_id, usdc_asset_id] {
        assert_eq!(
            protocol_fee_receiver_fees(asset_id).await,
            dex_protocol_fees[asset_id]
        );
    }

    // The NEAR is swapped for XAUT, whose swap pays protocol fees in NEAR again
    let near_swapped = engine_protocol_fees[near_asset_id];
    let result = swap_protocol_fees(near_asset_id).transact().await.unwrap();
    assert_success(&result).unwrap();
    let events = amp_events(&result);
    let [(pool_id, amount_in, xaut_out)] = swaps_of(&events)[..] else {
        panic!("Expected one swap, got {events:?}");
    };
    assert_eq!((pool_id, amount_in), (near_xaut_pool_id, near_swapped));
    let [(_, near_protocol_fee)] = protocol_fees_of(&events)[..] else {
        panic!("Expected one protocol fee in NEAR");
    };
    *engine_protocol_fees.get_mut(near_asset_id).unwrap() = near_protocol_fee / 2;
    *engine_protocol_fees.get_mut(&xaut_asset_id).unwrap() += xaut_out;
    assert_eq!(
        get_protocol_fee_balances(dex_engine_contract).await,
        engine_protocol_fees
    );

    // The USDC is swapped once the oracle responds, if it's more than 10 times the oracle's fee
    // after the fee, which is paid from it
    set_usdc_oracle_fee(engine_protocol_fees[usdc_asset_id] / 10).await;
    let result = swap_protocol_fees(usdc_asset_id).transact().await.unwrap();
    assert!(
        format!("{result:?}")
            .contains("Swap amount should be at least 10x higher than the oracle fee")
    );
    set_usdc_oracle_fee(usdc_oracle_fee).await;
    let oracle_usdc_fees_before = inner_balance(
        dex_engine_contract,
        AccountOrDexId::Account(deployer.id().clone()),
        usdc_asset_id,
    )
    .await;
    let usdc_swapped = engine_protocol_fees[usdc_asset_id] - usdc_oracle_fee;
    let waiting = swap_protocol_fees(usdc_asset_id)
        .transact_async()
        .await
        .unwrap();
    let nonces = waiting_for_oracle_request(sandbox, &[&waiting], &prices_request).await;
    let outcome = oracle_respond(
        sandbox,
        dex_engine_contract,
        &test.oracle_key,
        &prices_request,
        near_sdk::borsh::to_vec(&agreeing_prices()).unwrap(),
        nonces,
    )
    .await;
    assert_gas_key_call_success(&outcome).unwrap();
    let result = waiting.await.unwrap();
    assert_success(&result).unwrap();
    let events = amp_events(&result);
    let [(first_pool_id, usdc_in, _), (second_pool_id, _, xaut_out)] = swaps_of(&events)[..] else {
        panic!("Expected two swaps, got {events:?}");
    };
    assert_eq!(
        (first_pool_id, second_pool_id),
        (near_usdc_pool_id, near_xaut_pool_id)
    );
    assert_eq!(usdc_in, usdc_swapped);
    for (asset_id, protocol_fee) in protocol_fees_of(&events) {
        *engine_protocol_fees.get_mut(&asset_id).unwrap() += protocol_fee / 2;
    }
    *engine_protocol_fees.get_mut(usdc_asset_id).unwrap() -= usdc_swapped + usdc_oracle_fee;
    *engine_protocol_fees.get_mut(&xaut_asset_id).unwrap() += xaut_out;
    assert_eq!(
        get_protocol_fee_balances(dex_engine_contract).await,
        engine_protocol_fees
    );
    assert_eq!(
        inner_balance(
            dex_engine_contract,
            AccountOrDexId::Account(deployer.id().clone()),
            usdc_asset_id,
        )
        .await,
        oracle_usdc_fees_before + usdc_oracle_fee
    );
}
