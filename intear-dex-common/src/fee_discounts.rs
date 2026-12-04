use near_sdk::{AccountId, BlockHeight, borsh::BorshDeserialize, near};

use crate::{AssetId, FeeFraction, SwapRequestAmount};

/// 100% = 1000000
#[near(serializers=[borsh, json])]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct FeeDiscountFraction(u32);

pub const FULL_FEE_DISCOUNT: FeeDiscountFraction = FeeDiscountFraction::new(1_000_000);

/// The most of a swap's fees that a discount takes its part of, 1%. Pools with higher fees keep
/// the rest, so a 25% discount on a 10% fee takes off 0.25%.
pub const MAX_DISCOUNTED_FEE: FeeFraction = FeeFraction::new(10_000);

impl FeeDiscountFraction {
    pub const fn new(millionths: u32) -> Self {
        Self(millionths)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    /// The discount on each of the fees that add up to `total_fee`, so that they lose at most
    /// this discount of [`MAX_DISCOUNTED_FEE`] together, rounded down
    pub fn of_total_fee(self, total_fee: FeeFraction) -> Self {
        if total_fee <= MAX_DISCOUNTED_FEE {
            return self;
        }
        let discount_of_total_fee = u64::from(self.0)
            .checked_mul(u64::from(MAX_DISCOUNTED_FEE.get()))
            .expect("Fee discount overflow")
            .checked_div(u64::from(total_fee.get()))
            .expect("Total fee is above the max discounted fee");
        Self(
            u32::try_from(discount_of_total_fee)
                .expect("Discount of a higher fee can't be higher than the discount"),
        )
    }

    /// `fee` without the discount, rounded down
    pub fn apply(self, fee: FeeFraction) -> FeeFraction {
        let remaining_millionths = FULL_FEE_DISCOUNT
            .0
            .checked_sub(self.0)
            .expect("Fee discount can't exceed 100%");
        let discounted = u64::from(fee.get())
            .checked_mul(u64::from(remaining_millionths))
            .expect("Fee fraction overflow")
            .checked_div(u64::from(FULL_FEE_DISCOUNT.0))
            .expect("Dividing by the full fee discount");
        FeeFraction::new(
            u32::try_from(discounted)
                .expect("Discounted fee can't be higher than the original fee"),
        )
    }
}

/// The fee discount of a swap message from before the engine took fee discounts, which dexes
/// signed for themselves. Dexes read past it, and the swap pays full fees.
#[derive(BorshDeserialize)]
#[borsh(crate = "near_sdk::borsh", use_discriminant = true)]
#[repr(u8)]
#[allow(dead_code)]
pub enum FeeDiscountInSwapMessage<Route> {
    None = 0,
    ForSwap {
        route: Route,
        asset_in: AssetId,
        asset_out: AssetId,
        trader_id: Option<AccountId>,
        amount: SwapRequestAmount,
        fee_discount: FeeDiscountFraction,
        expiration_block_height: BlockHeight,
        signature: Vec<u8>,
    } = 1,
    ForTrader {
        trader_id: AccountId,
        fee_discount: FeeDiscountFraction,
        expiration_block_height: BlockHeight,
        signature: Vec<u8>,
    } = 2,
}
