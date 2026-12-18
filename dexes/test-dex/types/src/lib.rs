pub use intear_dex_common::AssetWithBalance;
use intear_dex_common::{AssetId, TokenAmount};
use near_sdk::{AccountId, PublicKeyHandle, near};

pub type PoolId = u64;

/// The message of a swap, which picks how the dex swaps
#[near(serializers=[borsh])]
pub enum SwapMessage {
    /// Swap an asset for the same amount of itself
    Same,
    /// Swap on an x * y = k pool
    Pool { pool_id: PoolId },
    /// Swap an exact amount of an asset for itself less `protocol_fee`, of which the engine
    /// takes its share if it takes protocol fees in the asset, and the dex keeps the rest
    SameWithProtocolFee { protocol_fee: TokenAmount },
    /// Swap at the rate that the oracle with `oracle_key` responded to
    /// `request` with: the borsh of a u128 of output per input. The dex
    /// pays the output from its own balance, and trusts any oracle.
    OracleRate {
        oracle_key: PublicKeyHandle,
        request: Vec<u8>,
    },
}

#[near(serializers=[borsh])]
pub struct CreatePoolArgs {
    pub assets: (AssetId, AssetId),
}

#[near(serializers=[borsh])]
pub struct CreatePoolResponse {
    pub pool_id: PoolId,
}

#[near(serializers=[borsh])]
pub struct AddLiquidityArgs {
    pub pool_id: PoolId,
}

#[near(serializers=[borsh])]
pub struct RemoveLiquidityArgs {
    pub pool_id: PoolId,
    pub assets_to_remove: (TokenAmount, TokenAmount),
}

#[derive(PartialEq, Debug)]
#[near(serializers=[borsh])]
pub struct SimplePool {
    pub assets: (AssetWithBalance, AssetWithBalance),
    pub owner_id: AccountId,
}
