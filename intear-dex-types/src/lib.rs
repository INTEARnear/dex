#![deny(clippy::arithmetic_side_effects)]

use std::{collections::HashMap, fmt::Display};

use intear_dex_common::{
    AssetId, DexId, FULL_FEE_FRACTION, FeeDiscountFraction, FeeFraction, SwapRequest,
    SwapRequestAmount, TokenAmount, expect, fraction_of,
};
use near_sdk::{
    AccountId, BlockHeight, PublicKey, PublicKeyHandle,
    json_types::{Base58CryptoHash, Base64VecU8},
    near,
    serde::Deserialize,
};

pub const CAN_PAUSE: &[&str] = &["slimedragon.near", "pause.slimedragon.near"];

/// The most all referrers of a swap can charge together
pub const MAX_REFERRAL_FEE_FRACTION: FeeFraction = FeeFraction::new(FULL_FEE_FRACTION.get() / 20); // 5%
pub const MAX_REFERRERS: usize = 5;

/// Fees a swap pays referrers out of its input, before the dex gets it. Each
/// fee goes to the referrer's internal balance of the input asset, and a
/// referrer who hasn't registered that asset isn't paid, so the trader keeps
/// that fee. In a batch of operations, only the first swap pays them, not
/// counting the [`OracleFeeSwap`].
#[derive(Clone, Default, Debug)]
#[near(serializers=[json])]
pub struct ReferralFees(pub Vec<(AccountId, FeeFraction)>);

/// Takes the output of an exact-in swap above `quote_expected_amount`, or what
/// an exact-out swap takes with its referral fees below it of the input, into
/// `quote_improvement_receiver`'s internal balance of that asset, so the trader
/// gets at most, or pays at least, what the quote expected.
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct QuoteImprovementFee {
    pub quote_expected_amount: TokenAmount,
    pub quote_improvement_receiver: AccountId,
}

impl ReferralFees {
    pub fn assert_valid(&self) {
        expect!(
            self.0.len() <= MAX_REFERRERS,
            "At most {MAX_REFERRERS} referrers are allowed"
        );
        let total_fee_fraction = self
            .0
            .iter()
            .try_fold(FeeFraction::ZERO, |total, (_, fee_fraction)| {
                total.checked_add(*fee_fraction)
            });
        expect!(
            total_fee_fraction.is_some_and(|total| total <= MAX_REFERRAL_FEE_FRACTION),
            "Referral fees must add up to at most {MAX_REFERRAL_FEE_FRACTION}"
        );
    }

    /// The fee of each referrer out of `amount_in` that includes the fees, rounded down
    pub fn amounts_out_of(&self, amount_in: TokenAmount) -> Vec<(AccountId, TokenAmount)> {
        self.0
            .iter()
            .map(|(referrer_id, fee_fraction)| {
                let fee = fraction_of(amount_in.get(), *fee_fraction, FULL_FEE_FRACTION, false);
                (referrer_id.clone(), TokenAmount::new(fee))
            })
            .collect()
    }

    /// The fee of each referrer on top of `dex_amount_in`, rounded up, so that each fee is its
    /// fraction of the total input
    pub fn amounts_on_top_of(&self, dex_amount_in: TokenAmount) -> Vec<(AccountId, TokenAmount)> {
        let total_fee_fraction = self
            .0
            .iter()
            .try_fold(FeeFraction::ZERO, |total, (_, fee_fraction)| {
                total.checked_add(*fee_fraction)
            })
            .expect("Referral fees overflow");
        let dex_fraction = FULL_FEE_FRACTION
            .checked_sub(total_fee_fraction)
            .expect("Referral fees exceed 100%");
        self.0
            .iter()
            .map(|(referrer_id, fee_fraction)| {
                let fee = fraction_of(dex_amount_in.get(), *fee_fraction, dex_fraction, true);
                (referrer_id.clone(), TokenAmount::new(fee))
            })
            .collect()
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
#[near(serializers=[borsh, json])]
pub enum AccountOrDexId {
    Account(AccountId),
    Dex(DexId),
}

impl Display for AccountOrDexId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Account(account) => write!(f, "Account({account})"),
            Self::Dex(dex_id) => write!(f, "Dex({dex_id})"),
        }
    }
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub enum SwapOperationAmount {
    Amount(SwapRequestAmount),
    OutputOfLastIn,
    EntireBalanceIn,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[near(serializers=[borsh, json])]
pub enum SwapAdvancedMode {
    /// Try every option and swap on the one with the best result
    FindBest,
    /// Swap on the first option, in order, that succeeds and meets the
    /// constraint, without trying the options after it
    FallbackQueue,
}

/// A dex that [`Operation::SwapAdvanced`] can swap on, with the message to pass to it
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct SwapOption {
    pub dex_id: DexId,
    pub message: Base64VecU8,
}

/// A swap that buys exactly the fee of an [`Operation::OracleRequest`] with
/// `asset_in` before the request is made, for traders who don't have an asset
/// that the oracle takes fees in. It pays no referral fees.
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct OracleFeeSwap {
    pub dex_id: DexId,
    pub message: Base64VecU8,
    pub asset_in: AssetId,
    /// Maximum amount in
    pub constraint: Option<TokenAmount>,
}

/// The contract that stakers lock `token_id` in, which the engine sends what it swapped its
/// protocol fees for with `ft_transfer_call` and [`PROTOCOL_FEES_MSG`]
#[derive(Clone, PartialEq, Eq, Debug)]
#[near(serializers=[borsh, json])]
pub struct StakingContract {
    pub account_id: AccountId,
    pub token_id: AccountId,
}

/// What the engine sends to the staking contract with what it swapped protocol fees for
pub const PROTOCOL_FEES_MSG: &str = "revenue";

/// How `swap_protocol_fees` swaps the protocol fees in an asset for the staking token.
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct ProtocolFeeRoute {
    pub oracle_request: Option<ProtocolFeeOracleRequest>,
    /// Each swap takes the whole output of the one before it, and the last outputs the staking
    /// token
    pub swaps: Vec<ProtocolFeeSwap>,
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct ProtocolFeeSwap {
    pub dex_id: DexId,
    pub message: Base64VecU8,
    pub asset_out: AssetId,
}

/// Like [`Operation::OracleRequest`], with the oracle's current fee in `fee_asset_id` paid from
/// the protocol fees in it
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct ProtocolFeeOracleRequest {
    pub oracle_key: PublicKeyHandle,
    pub dex_id: DexId,
    pub request: Base64VecU8,
    pub fee_asset_id: AssetId,
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub enum Operation {
    /// Register storage for assets. No-op if assets are
    /// already registered for the given account or dex.
    RegisterAssets {
        asset_ids: Vec<AssetId>,
        r#for: Option<AccountOrDexId>,
    },
    /// Withdraw assets to `to`, or to the user if it's None.
    /// They come from the user's inner balance, or when the
    /// operations come with a deposit, from what the deposit
    /// and the operations before it left, and
    /// [`WithdrawAmount::Full`] takes all of that. If the
    /// withdrawal fails, the assets go to the inner balance of
    /// `to` if it has the asset registered, or else to the
    /// user's, or to `rescue_address`'s if the user hasn't
    /// registered the asset.
    Withdraw {
        asset_id: AssetId,
        amount: WithdrawAmount,
        to: Option<AccountId>,
        /// Required when the operations come with a deposit
        /// (`*_transfer_call` or `deposit_near`) whose sender
        /// hasn't registered this asset, and not read otherwise.
        /// It must have the asset registered.
        rescue_address: Option<AccountId>,
    },
    /// Swap assets between two assets on the selected dex.
    SwapSimple {
        dex_id: DexId,
        message: Base64VecU8,
        asset_in: AssetId,
        asset_out: AssetId,
        amount: SwapOperationAmount,
        /// Either minimum amount out (for ExactIn) or maximum amount in (for ExactOut)
        constraint: Option<TokenAmount>,
        quote_improvement_fee: Option<QuoteImprovementFee>,
    },
    /// Simulate the swap on `options` and swap on the one that `mode` picks:
    /// the one that gives the most output (for ExactIn) or takes the least
    /// input (for ExactOut), or the first one that meets the constraint.
    /// Options whose simulation fails are skipped, and the simulation of the
    /// chosen option is made real, without running the dex again.
    SwapAdvanced {
        asset_in: AssetId,
        asset_out: AssetId,
        amount: SwapOperationAmount,
        /// Either minimum amount out (for ExactIn) or maximum amount in (for ExactOut)
        constraint: Option<TokenAmount>,
        quote_improvement_fee: Option<QuoteImprovementFee>,
        options: Vec<SwapOption>,
        mode: SwapAdvancedMode,
    },
    /// Call a method on a dex.
    DexCall {
        dex_id: DexId,
        method: String,
        args: Base64VecU8,
        attached_assets: HashMap<AssetId, TokenAmount>,
    },
    /// Transfer assets to a different account or dex.
    TransferAsset {
        to: AccountOrDexId,
        asset_id: AssetId,
        amount: TokenAmount,
    },
    /// Convert some of AssetId::Near to storage for an account
    /// or a dex.
    StorageDeposit {
        amount: TokenAmount,
        r#for: Option<AccountOrDexId>,
    },
    /// Ask the oracle that has `oracle_key` to respond to `request`, which
    /// `dex_id` reads with the `oracle_request` host function. Only allowed as
    /// the first operation. The operations after the request run once the
    /// oracle responds, and deposited assets are held until then, or refunded
    /// if the oracle doesn't respond in time. The request and the response are
    /// at most 1024 bytes.
    ///
    /// `fee` is the asset that the oracle is paid in and what it takes for a
    /// request in it, exactly as the oracle set it, or the request fails. It's
    /// taken from the deposit, which must be of that asset unless `swap` buys
    /// it with the deposited asset, or from the balance of the account that
    /// called `execute_operations`, or bought with them by `swap`. The oracle
    /// keeps it once it responds, even if the operations after the request fail,
    /// and it's refunded in the fee asset if the oracle doesn't respond in time.
    ///
    /// A deposit that isn't used is refunded to its sender, or if that fails
    /// and the sender has no balance of it on the engine, to the balance of
    /// `rescue_address`, like a withdrawal.
    OracleRequest {
        oracle_key: PublicKeyHandle,
        dex_id: DexId,
        request: Base64VecU8,
        fee: (AssetId, TokenAmount),
        swap: Option<OracleFeeSwap>,
        rescue_address: Option<AccountId>,
    },
    /// Respond to the request with `request_hash` as the oracle that has
    /// `oracle_key`, like its `oracle_respond`, but with its signature instead
    /// of a transaction that its key signs, so the oracle can respond in the
    /// same transfer call that deposits what the operations after the request
    /// need. Fails if the operations of any of `nonces` don't wait for it.
    RespondToOracleRequest {
        oracle_key: PublicKey,
        request_hash: Base58CryptoHash,
        response: Base64VecU8,
        nonces: Vec<Base64VecU8>,
        /// Signature of sha256(borsh([`OracleResponseSignaturePayload`])) by
        /// `oracle_key`
        signature: Base64VecU8,
    },
}

/// What an oracle signs for [`Operation::RespondToOracleRequest`]
#[derive(Debug)]
#[near(serializers=[borsh])]
pub struct OracleResponseSignaturePayload {
    pub chain_id: String,
    pub engine_contract_id: AccountId,
    pub request_hash: Base58CryptoHash,
    pub response: Base64VecU8,
    pub nonces: Vec<Base64VecU8>,
}

/// The most blocks before a [`TraderFeeDiscount`] expires, about 7 days
pub const MAX_TRADER_FEE_DISCOUNT_BLOCKS: BlockHeight = 1_008_000;

/// A discount on the pool and protocol fees of every swap of the operations it comes with, signed
/// by the engine's fee discount signer, which dexes read with the `fee_discount` host function.
/// It doesn't reduce referral fees, and can be unused by third-party DEXes not affiliated with TEAR
/// token that don't respect the discount.
#[derive(Clone, Debug)]
#[near(serializers=[json])]
pub struct SignedFeeDiscount {
    pub discount: FeeDiscount,
    /// Signature of sha256(borsh([`FeeDiscountSignaturePayload`])) by the engine's fee discount
    /// signer
    pub signature: Base64VecU8,
}

#[derive(Clone, PartialEq, Debug)]
#[near(serializers=[borsh, json])]
pub enum FeeDiscount {
    ForOperations(OperationsFeeDiscount),
    ForTrader(TraderFeeDiscount),
}

/// A discount on the swaps of one batch of operations
#[derive(Clone, PartialEq, Debug)]
#[near(serializers=[borsh, json])]
pub struct OperationsFeeDiscount {
    /// sha256 of the borsh of the operations, where a `swap_simple` is the one
    /// [`Operation::SwapSimple`] of its arguments
    pub operations_hash: Base58CryptoHash,
    /// The only alleged trader who can use the discount, anyone can if `None`
    pub trader_id: Option<AccountId>,
    /// [`FULL_FEE_DISCOUNT`](intear_dex_common::FULL_FEE_DISCOUNT) waives pool and protocol fees
    /// entirely
    pub fee_discount: FeeDiscountFraction,
    pub expiration_block_height: BlockHeight,
}

/// A discount on every swap of the trader until it expires, only in calls that the trader makes
/// directly, not in transfer calls
#[derive(Clone, PartialEq, Debug)]
#[near(serializers=[borsh, json])]
pub struct TraderFeeDiscount {
    pub trader_id: AccountId,
    pub fee_discount: FeeDiscountFraction,
    /// At most [`MAX_TRADER_FEE_DISCOUNT_BLOCKS`] after the block of the swap
    pub expiration_block_height: BlockHeight,
}

/// What the fee discount signer signs for [`SignedFeeDiscount`]
#[derive(Debug)]
#[near(serializers=[borsh])]
pub struct FeeDiscountSignaturePayload {
    pub chain_id: String,
    pub engine_contract_id: AccountId,
    pub discount: FeeDiscount,
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct DexCallAfterDeploy {
    pub method: String,
    pub args: Base64VecU8,
    pub attached_assets: HashMap<AssetId, TokenAmount>,
}

#[derive(Clone, Debug)]
#[near(serializers=[json])]
pub struct UnsignedOracleResponse {
    pub oracle_key: PublicKeyHandle,
    pub request: Base64VecU8,
    pub response: Base64VecU8,
}

#[near(serializers=[borsh, json])]
#[derive(Clone, Copy, Debug)]
pub enum WithdrawAmount {
    Full { at_least: Option<TokenAmount> },
    Exact(TokenAmount),
    PreviousSwapOutput,
}

#[near(serializers=[json])]
#[derive(Clone, Copy, Debug)]
pub enum DirectWithdrawAmount {
    Full { at_least: Option<TokenAmount> },
    Exact(TokenAmount),
}

#[near(serializers=[json])]
#[serde(untagged)]
pub enum DepositMessage {
    Operations(Vec<Operation>),
    Advanced {
        operations: Vec<Operation>,
        referrer: Option<AccountId>,
        #[serde(default)]
        referral_fees: ReferralFees,
        #[serde(default)]
        fee_discount: Option<SignedFeeDiscount>,
    },
}

impl DepositMessage {
    pub fn operations(&self) -> Vec<Operation> {
        match self {
            Self::Operations(operations) => operations.clone(),
            Self::Advanced { operations, .. } => operations.clone(),
        }
    }

    pub fn referrer(&self) -> Option<AccountId> {
        match self {
            Self::Advanced { referrer, .. } => referrer.clone(),
            _ => None,
        }
    }

    pub fn referral_fees(&self) -> ReferralFees {
        match self {
            Self::Advanced { referral_fees, .. } => referral_fees.clone(),
            _ => ReferralFees::default(),
        }
    }

    pub fn fee_discount(&self) -> Option<SignedFeeDiscount> {
        match self {
            Self::Advanced { fee_discount, .. } => fee_discount.clone(),
            _ => None,
        }
    }
}

/// An event that a dex logged through the engine's `dex_event` host function,
/// compressed with the other dex events of a call in
/// [`IntearDexEvent::DexEventsBorsh`]. `event` is the borsh of the dex's own
/// event type.
#[near(serializers=[borsh])]
#[derive(Clone, Debug)]
pub struct DexEventData {
    pub dex_id: DexId,
    pub event: Vec<u8>,
    pub referrer: Option<AccountId>,
    pub user: Option<AccountId>,
}

/// Balance of an asset that an account or dex has at the end of a call
#[derive(Clone, Debug)]
#[near(serializers=[json])]
pub struct BalanceUpdate {
    pub owner: AccountOrDexId,
    pub asset_id: AssetId,
    pub balance: TokenAmount,
}

#[allow(deprecated)]
mod deprecation_warning_workaround {
    use super::*;

    #[near(event_json(standard = "inteardex"))]
    #[derive(Deserialize, Debug)]
    pub enum IntearDexEvent {
        #[event_version("1.1.0")]
        DexDeployed {
            dex_id: DexId,
            code_hash: Base58CryptoHash,
            swap_code_hash: Option<Base58CryptoHash>,
        },
        #[event_version("1.0.0")]
        DexEvent {
            dex_id: DexId,
            event: near_sdk::serde_json::Value,
            referrer: Option<AccountId>,
            user: Option<AccountId>,
        },
        /// The events of dexes in a call: base64 of an lz4 block prefixed with its
        /// uncompressed length as a little-endian u32, which is what
        /// `lz4_flex::decompress_size_prepended` reads, of the borsh of a
        /// `Vec<DexEventData>`
        #[event_version("1.0.0")]
        DexEventsBorsh(String),
        #[event_version("1.0.0")]
        UserDeposit {
            account_id: AccountId,
            asset_id: AssetId,
            amount: TokenAmount,
        },
        #[event_version("1.0.0")]
        Withdraw {
            from: AccountOrDexId,
            to: AccountId,
            asset_id: AssetId,
            amount: TokenAmount,
        },
        /// The final balance of each owner and asset whose balance changed in
        /// a call, in the order they first changed
        #[event_version("2.0.0")]
        BalanceUpdates(Vec<BalanceUpdate>),
        /// Not logged anymore.
        #[deprecated]
        #[event_version("1.0.0")]
        UserBalanceUpdate {
            account_id: AccountId,
            asset_id: AssetId,
            balance: TokenAmount,
        },
        /// A dex's balance after it changed, one log per change. Logged until
        /// `balance_updates` replaced it, so only read, for backfilling.
        #[deprecated]
        #[event_version("1.0.0")]
        DexBalanceUpdate {
            dex_id: DexId,
            asset_id: AssetId,
            balance: TokenAmount,
        },
        #[event_version("1.1.0")]
        Swap {
            dex_id: DexId,
            request: SwapRequest,
            amount_in: TokenAmount,
            amount_out: TokenAmount,
            trader: AccountId,
            referrer: Option<AccountId>,
            #[serde(default)]
            referral_fees_paid: Vec<(AccountId, TokenAmount)>,
            /// Out of `amount_out` for ExactIn, and on top of `amount_in` and
            /// the referral fees for ExactOut
            #[serde(default)]
            quote_improvement_fee_paid: Option<(AccountId, TokenAmount)>,
        },
        /// Operations wait for the oracle that has `oracle_key` to respond to
        /// `request` with `oracle_respond`, which names them by `nonce`
        #[event_version("1.0.0")]
        OracleRequest {
            oracle_key: PublicKeyHandle,
            dex_id: DexId,
            request: Base64VecU8,
            nonce: Base64VecU8,
        },
        /// The staking contract took `amount` of what protocol fees were swapped for
        #[event_version("1.0.0")]
        ProtocolFeesSent {
            staking_contract_id: AccountId,
            asset_id: AssetId,
            amount: TokenAmount,
        },
    }
}
pub use deprecation_warning_workaround::*;
