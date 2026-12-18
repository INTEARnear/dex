use color_eyre::Section;
use color_eyre::eyre::Report;
use intear_dex_common::{AssetId, DexId};
use intear_dex_types::CAN_PAUSE;
use near_primitives::types::AccountId;
use xyk_dex_types::{
    FeeAmountError, FeeConfigurationError, MAX_FEE_RECEIVERS, PROTOCOL_FEE_RECEIVER_ID, PoolId,
};

use crate::deployment::ENGINE_ACCOUNT_ID;

/// Problems found in chain state before signing. Suggested commands end with
/// the network step, so near-cli-rs only asks how to sign.
#[derive(Debug, thiserror::Error)]
pub enum PreflightError {
    #[error("{account_id} doesn't exist on network {network_name}")]
    AccountMissing {
        account_id: AccountId,
        network_name: String,
    },
    #[error("Dex {dex_id} doesn't exist on {ENGINE_ACCOUNT_ID} (network {network_name})")]
    DexMissing { dex_id: DexId, network_name: String },
    #[error("{ENGINE_ACCOUNT_ID} is paused, so nothing can change until it's unpaused")]
    EnginePaused,
    #[error("near-cli has no key of {account_id} on network {network_name}")]
    NoKeyInNearCli {
        account_id: AccountId,
        network_name: String,
    },
    #[error("{oracle_key} is already an oracle key of {ENGINE_ACCOUNT_ID}")]
    OracleKeyExists { oracle_key: String },
    #[error("{oracle_key} isn't an oracle key of {ENGINE_ACCOUNT_ID}")]
    NotAnOracleKey { oracle_key: String },
    #[error(
        "{signer_public_key} would sign, but isn't an oracle key of {ENGINE_ACCOUNT_ID}, and remove_oracle_key deletes whichever key signs"
    )]
    SignerNotAnOracleKey { signer_public_key: String },
    #[error(
        "{signer_public_key} would sign, but create_oracle_key only adds the key that signs, and it would add {oracle_key}"
    )]
    SignerNotCreatedOracleKey {
        signer_public_key: String,
        oracle_key: String,
    },
    #[error("{deposit} doesn't cover the storage of the oracle key, which takes {storage_cost}")]
    OracleKeyDepositTooSmall {
        deposit: String,
        storage_cost: String,
    },
    #[error("The oracle key {oracle_key} has no fee receiver on {ENGINE_ACCOUNT_ID}")]
    NoOracleFeeReceiver { oracle_key: String },
    #[error(
        "{signer_id} can't set the fees of the oracle key {oracle_key}; only its fee receiver {fee_receiver_id} can"
    )]
    NotOracleFeeReceiver {
        signer_id: AccountId,
        oracle_key: String,
        fee_receiver_id: AccountId,
    },
    #[error("The oracle {oracle_key} has set no fees on {ENGINE_ACCOUNT_ID}, so it can't be asked")]
    OracleWithoutFees { oracle_key: String },
    #[error(
        "{owner}'s balance on {ENGINE_ACCOUNT_ID} pays none of the fees of the oracle {oracle_key} on top of the liquidity: {fees}"
    )]
    OracleFeeUnaffordable {
        owner: AccountId,
        oracle_key: String,
        fees: String,
    },
    #[error("{signer_id} can't pause or unpause {ENGINE_ACCOUNT_ID}")]
    NotAllowedToPause { signer_id: AccountId },
    #[error("{ENGINE_ACCOUNT_ID} is already paused")]
    AlreadyPaused,
    #[error("{ENGINE_ACCOUNT_ID} isn't paused")]
    NotPaused,
    #[error(
        "{ENGINE_ACCOUNT_ID} has {available} that it doesn't owe anyone, but the storage this transaction adds needs {needed}"
    )]
    UntrackedNearShort { available: String, needed: String },
    #[error(
        "{account_id} can spend {available} from its wallet, but this transaction needs up to {needed}"
    )]
    InsufficientWalletBalance {
        account_id: AccountId,
        available: String,
        needed: String,
    },
    #[error("{account_id} has {available} in its wallet, but this needs {needed}")]
    InsufficientTokenBalance {
        account_id: AccountId,
        available: String,
        needed: String,
    },
    #[error("{owner} has {available} on {ENGINE_ACCOUNT_ID}, but this needs {needed}")]
    InsufficientEngineBalance {
        owner: String,
        available: String,
        needed: String,
    },
    #[error("{asset_label} isn't registered for {signer_id} on {ENGINE_ACCOUNT_ID}")]
    AssetNotRegisteredForSigner {
        signer_id: AccountId,
        asset_label: String,
        register_command: String,
    },
    #[error("{assets} already registered for {owner}")]
    AlreadyRegistered { owner: String, assets: String },
    #[error("{owner} has no storage balance on {ENGINE_ACCOUNT_ID}")]
    NoStorageBalance { owner: String },
    #[error("{owner} has no storage balance available to withdraw on {ENGINE_ACCOUNT_ID}")]
    NoStorageAvailable { owner: String },
    #[error("{owner} has no {asset_label} on {ENGINE_ACCOUNT_ID}")]
    NoBalance { owner: String, asset_label: String },
    #[error("{signer_id} can't transfer to itself")]
    TransferToSelf { signer_id: AccountId },
    #[error("Depositing {asset_id} isn't supported yet")]
    UnsupportedDeposit { asset_id: String },
    #[error("{owner} has {available} of storage balance available, less than {requested}")]
    StorageWithdrawalTooLarge {
        owner: String,
        available: String,
        requested: String,
    },
    #[error("Storage deposits on {ENGINE_ACCOUNT_ID} must be at least {minimum}")]
    StorageDepositTooSmall { minimum: String },
    #[error("The amount must be more than zero")]
    ZeroAmount,
    #[error("This transaction needs {needed} of gas, more than the {limit} a transaction can have")]
    TooMuchGas { needed: String, limit: String },
    #[error("Only {deployer}, which deployed {dex_id}, can withdraw its storage balance")]
    NotDexDeployer { dex_id: DexId, deployer: AccountId },
    #[error(
        "{dex_id}'s storage balance on {ENGINE_ACCOUNT_ID} already covers the translation of its code"
    )]
    DexStorageCoversTranslation { dex_id: DexId },
    #[error(
        "{signer_id} can't deploy dex code: {ENGINE_ACCOUNT_ID} only takes code from its trusted code deployer, {trusted_code_deployer}"
    )]
    NotTrustedCodeDeployer {
        signer_id: AccountId,
        trusted_code_deployer: AccountId,
    },
    #[error(
        "{signer_id} can't hand over the permission to deploy dex code: only the trusted code deployer, {trusted_code_deployer}, can"
    )]
    CantHandOverCodeDeployment {
        signer_id: AccountId,
        trusted_code_deployer: AccountId,
    },
    #[error("{account_id} is already the trusted code deployer of {ENGINE_ACCOUNT_ID}")]
    AlreadyTrustedCodeDeployer { account_id: AccountId },
    #[error(
        "{ENGINE_ACCOUNT_ID} must be paused to rescue assets, so that no withdrawal is in flight while it counts what it holds"
    )]
    NotPausedForRescue,
    #[error(
        "{ENGINE_ACCOUNT_ID} holds {held}, less than the {in_custody} that balances on it add up to, so none of it is untracked"
    )]
    CustodyDeficit { held: String, in_custody: String },
    #[error("{ENGINE_ACCOUNT_ID} has no untracked {asset_label} to rescue")]
    NothingToRescue { asset_label: String },
    #[error("{ENGINE_ACCOUNT_ID} has {untracked} untracked, less than {requested}")]
    RescueTooLarge {
        untracked: String,
        requested: String,
    },
    #[error("{receiver_id} has no storage on {token_id}, so it can't receive the rescued tokens")]
    RescueReceiverNotRegisteredWithToken {
        receiver_id: AccountId,
        token_id: AccountId,
    },
    #[error("The swap method of dexes is only for swaps, which dex call doesn't make")]
    ReservedDexMethod,
    #[error("{dex_id} is already initialized")]
    AlreadyInitialized { dex_id: DexId },
    #[error(
        "{ENGINE_ACCOUNT_ID} runs code from before call_after_deploy, which would deploy the code without calling {method} on it"
    )]
    EngineWithoutCallAfterDeploy { method: String },
    #[error(
        "{ENGINE_ACCOUNT_ID} runs code from before swap code, which would deploy the code without the swap code"
    )]
    EngineWithoutSwapCode,
    #[error(
        "{ENGINE_ACCOUNT_ID} runs code from before it took fee discounts, which can't run the code for {dex_id}, since that code reads fee discounts from it"
    )]
    EngineBeforeFeeDiscounts { dex_id: DexId },
    #[error(
        "{ENGINE_ACCOUNT_ID} runs code from before it took protocol fees, which can't run the code for {dex_id}, since that code asks it which assets it takes protocol fees in"
    )]
    EngineBeforeProtocolFees { dex_id: DexId },
    #[error(
        "{ENGINE_ACCOUNT_ID} has no staking contract, which protocol fees are swapped and sent for"
    )]
    NoStakingContract,
    #[error("{ENGINE_ACCOUNT_ID} already sends protocol fees to {staking_contract_id}")]
    StakingContractUnchanged { staking_contract_id: AccountId },
    #[error(
        "{ENGINE_ACCOUNT_ID} swaps protocol fees for {current_token_id}, which can't change, since routes end in it"
    )]
    StakingTokenChange { current_token_id: AccountId },
    #[error(
        "Protocol fees in the staking token {token_id} are sent without swapping, so they have no route"
    )]
    RouteOfStakingToken { token_id: AccountId },
    #[error("The route ends in {route_end}, but it has to end in the staking token {token_id}")]
    RouteNotToStakingToken {
        route_end: String,
        token_id: AccountId,
    },
    #[error(
        "The oracle {oracle_key} doesn't take fees in {asset_label}, which the route pays it in"
    )]
    OracleFeeNotInAsset {
        oracle_key: String,
        asset_label: String,
    },
    #[error("Protocol fees in {asset_label} have no route to the staking token")]
    NoProtocolFeeRoute { asset_label: String },
    #[error("{ENGINE_ACCOUNT_ID} has no protocol fees in {asset_label}")]
    NoProtocolFees { asset_label: String },
    #[error(
        "{ENGINE_ACCOUNT_ID} has {available} of protocol fees, and what's left of it after the oracle's fee of {oracle_fee} has to be more than 10 times the fee"
    )]
    ProtocolFeesBelowOracleFee {
        available: String,
        oracle_fee: String,
    },
    #[error("{ENGINE_ACCOUNT_ID} already has {fee_discounts}")]
    FeeDiscountSignerUnchanged { fee_discounts: String },
    #[error("These fees aren't allowed: {problem}")]
    FeesNotAllowed { problem: String },
    #[error("A pool needs two different assets, not {asset_id} twice")]
    SameAssets { asset_id: AssetId },
    #[error("{asset_id} can't be in a pool: pools take NEAR, NEP-141 and NEP-245 assets")]
    UnsupportedPoolAsset { asset_id: AssetId },
    #[error(
        "{asset_id} has no metadata with its decimals, which an amp pool rates its amounts by at the oracle's prices"
    )]
    NoAssetDecimals { asset_id: AssetId },
    #[error("Only {}, which deployed {dex_id}, can {action}, and {signer_id} signed", dex_id.deployer)]
    NotDexOwner {
        dex_id: DexId,
        signer_id: AccountId,
        action: &'static str,
    },
    #[error("Pool #{pool_id} of {dex_id} already has {setting}")]
    PoolSettingUnchanged {
        dex_id: DexId,
        pool_id: PoolId,
        setting: String,
    },
    #[error("Pool #{pool_id} of {dex_id} has a fixed price, not an oracle")]
    PoolHasFixedPrice { dex_id: DexId, pool_id: PoolId },
    #[error("Pool #{pool_id} of {dex_id} has an oracle, not a fixed price")]
    PoolHasOracle { dex_id: DexId, pool_id: PoolId },
    #[error("Pool #{pool_id} of {dex_id} has no oracle price yet to estimate the shares at")]
    NoOraclePrice { dex_id: DexId, pool_id: PoolId },
    #[error("Launch pools pair NEAR with a token, so the token can't be NEAR itself")]
    LaunchOfNear,
    #[error("Pool #{pool_id} of {dex_id} is owned by {owner_id}, and {signer_id} signed")]
    NotPoolOwner {
        dex_id: DexId,
        pool_id: PoolId,
        owner_id: AccountId,
        signer_id: AccountId,
    },
    #[error("Pool #{pool_id} of {dex_id} is locked, so its fees and liquidity can't change")]
    PoolLocked { dex_id: DexId, pool_id: PoolId },
    #[error("Pool #{pool_id} of {dex_id} is a {kind} pool, and {reason}")]
    PoolKindNotSupported {
        dex_id: DexId,
        pool_id: PoolId,
        kind: &'static str,
        reason: &'static str,
    },
    #[error("Pool #{pool_id} of {dex_id} is already locked")]
    PoolAlreadyLocked { dex_id: DexId, pool_id: PoolId },
    #[error("{owner} has no shares in pool #{pool_id} of {dex_id}")]
    NoShares {
        owner: AccountId,
        dex_id: DexId,
        pool_id: PoolId,
    },
    #[error(
        "{owner} has {available} shares in pool #{pool_id} of {dex_id}, fewer than {requested}"
    )]
    NotEnoughShares {
        owner: AccountId,
        dex_id: DexId,
        pool_id: PoolId,
        available: u128,
        requested: u128,
    },
    #[error("{share} of the position is less than one share")]
    ShareTooSmall { share: String },
    #[error("Give one amount of each asset of the pool, {pair}")]
    AmountsOfOneAsset { pair: String },
    #[error("{owner} has no fees to withdraw in {assets} on {dex_id}")]
    NoPendingFees {
        owner: AccountId,
        assets: String,
        dex_id: DexId,
    },
    #[error("{account_id} has no community fees to claim in {assets} on {dex_id}")]
    NoCommunityFees {
        account_id: AccountId,
        assets: String,
        dex_id: DexId,
    },
    #[error(
        "{account_id} has no storage on {token_id}, so it can't receive the tokens in its wallet"
    )]
    NotRegisteredWithToken {
        account_id: AccountId,
        token_id: AccountId,
    },
    #[error(
        "A first storage deposit on {dex_id} must be at least {minimum}, which its record takes"
    )]
    OtcStorageDepositTooSmall { dex_id: DexId, minimum: String },
    #[error("That key already signs {account_id}'s trade intents on {dex_id}")]
    OtcAuthorizedKeyUnchanged {
        account_id: AccountId,
        dex_id: DexId,
    },
    #[error("{owner} has no {asset_label} on {dex_id}")]
    NoOtcBalance {
        owner: AccountId,
        asset_label: String,
        dex_id: DexId,
    },
    #[error("{owner} has {available} on {dex_id}, but this needs {needed}")]
    InsufficientOtcBalance {
        owner: AccountId,
        dex_id: DexId,
        available: String,
        needed: String,
    },
}

impl PreflightError {
    pub fn into_report(self) -> Report {
        let suggestion = match &self {
            Self::AccountMissing { .. } => Some(
                "Check the account id, or choose a connection to the network it's on".to_string(),
            ),
            Self::DexMissing { .. } => {
                Some("Check the dex id, or choose a connection to the network it's on".to_string())
            }
            Self::NotTrustedCodeDeployer {
                trusted_code_deployer,
                ..
            }
            | Self::CantHandOverCodeDeployment {
                trusted_code_deployer,
                ..
            } => Some(format!("Sign with {trusted_code_deployer}")),
            Self::NotPausedForRescue => Some(format!(
                "Pause it first with `engine pause`, signed by {}",
                CAN_PAUSE.join(" or ")
            )),
            Self::RescueReceiverNotRegisteredWithToken {
                receiver_id,
                token_id,
            } => Some(format!(
                "Rescue to an account that has storage on {token_id}, or pay for {receiver_id}'s storage there with its storage_deposit first"
            )),
            Self::NotPoolOwner { owner_id, .. } => Some(format!("Sign with {owner_id}")),
            Self::NotDexOwner { dex_id, .. } => Some(format!("Sign with {}", dex_id.deployer)),
            Self::NoOtcBalance { .. } => {
                Some("`otc account --assets …` shows the balances of an account".to_string())
            }
            Self::NoShares { .. } | Self::NotEnoughShares { .. } => Some(
                "`xyk liquidity show` or `amp liquidity show` shows the shares of an account"
                    .to_string(),
            ),
            Self::EnginePaused => Some(format!(
                "`engine info` shows whether it's still paused; {} can unpause it",
                CAN_PAUSE.join(" or ")
            )),
            Self::NotAllowedToPause { .. } => Some(format!("Sign with {}", CAN_PAUSE.join(" or "))),
            Self::NoKeyInNearCli { .. } => Some(
                "Import the account into near-cli with `near account import-account`, or give the public key instead"
                    .to_string(),
            ),
            Self::OracleKeyExists { .. } => {
                Some("`engine oracle top-up` adds to its gas balance".to_string())
            }
            Self::NotAnOracleKey { .. } => Some(
                "`engine oracle list` shows the oracle keys, and `engine oracle create-key` adds one"
                    .to_string(),
            ),
            Self::SignerNotAnOracleKey { .. } => Some(
                "Sign with the oracle key to remove, e.g. with sign-with-plaintext-private-key; `engine oracle list` shows the oracle keys"
                    .to_string(),
            ),
            Self::SignerNotCreatedOracleKey { .. } => Some(
                "Add the oracle key to the account that pays as a full access key, and sign with it, e.g. with sign-with-plaintext-private-key"
                    .to_string(),
            ),
            Self::OracleKeyDepositTooSmall { .. } => Some(
                "Pay more than its storage takes; the rest is the gas balance of the key"
                    .to_string(),
            ),
            Self::NoOracleFeeReceiver { .. } => Some(
                "`engine oracle list` shows the oracle keys with their fee receivers".to_string(),
            ),
            Self::NotOracleFeeReceiver {
                fee_receiver_id, ..
            } => Some(format!("Sign with {fee_receiver_id}")),
            Self::OracleFeeUnaffordable { .. } => {
                Some("`engine deposit` adds one of them to the balance".to_string())
            }
            Self::NoOraclePrice { .. } => Some("The pool's first swap sets it".to_string()),
            Self::UntrackedNearShort { .. } => Some(format!(
                "Send {ENGINE_ACCOUNT_ID} the NEAR it lacks, so the storage isn't paid with NEAR it holds for others"
            )),
            Self::AssetNotRegisteredForSigner {
                register_command, ..
            } => Some(format!("Register it first:\n    {register_command}")),
            Self::EngineWithoutCallAfterDeploy { .. }
            | Self::EngineWithoutSwapCode
            | Self::EngineBeforeFeeDiscounts { .. }
            | Self::EngineBeforeProtocolFees { .. } => {
                Some("Upgrade the engine with `engine upgrade` first".to_string())
            }
            Self::NoStakingContract => Some(
                "Set it first with `engine protocol-fees set-staking-contract`".to_string(),
            ),
            Self::NoProtocolFeeRoute { .. } => {
                Some("Set one first with `engine protocol-fees set-route`".to_string())
            }
            Self::NotRegisteredWithToken { token_id, .. } => Some(format!(
                "Use to-balance instead, or pay for storage on {token_id} with its storage_deposit first"
            )),
            Self::UnsupportedDeposit { .. } => Some(format!(
                "Send it to {ENGINE_ACCOUNT_ID} with nft_transfer_call or mt_transfer_call on its contract"
            )),
            Self::AlreadyPaused
            | Self::NotPaused
            | Self::NoStorageAvailable { .. }
            | Self::NoBalance { .. }
            | Self::TransferToSelf { .. }
            | Self::InsufficientWalletBalance { .. }
            | Self::InsufficientTokenBalance { .. }
            | Self::InsufficientEngineBalance { .. }
            | Self::AlreadyRegistered { .. }
            | Self::NoStorageBalance { .. }
            | Self::StorageWithdrawalTooLarge { .. }
            | Self::StorageDepositTooSmall { .. }
            | Self::ZeroAmount
            | Self::TooMuchGas { .. }
            | Self::NotDexDeployer { .. }
            | Self::DexStorageCoversTranslation { .. }
            | Self::AlreadyTrustedCodeDeployer { .. }
            | Self::CustodyDeficit { .. }
            | Self::NothingToRescue { .. }
            | Self::RescueTooLarge { .. }
            | Self::ReservedDexMethod
            | Self::AlreadyInitialized { .. }
            | Self::FeesNotAllowed { .. }
            | Self::SameAssets { .. }
            | Self::UnsupportedPoolAsset { .. }
            | Self::NoAssetDecimals { .. }
            | Self::PoolSettingUnchanged { .. }
            | Self::PoolHasFixedPrice { .. }
            | Self::PoolHasOracle { .. }
            | Self::OracleWithoutFees { .. }
            | Self::LaunchOfNear
            | Self::PoolLocked { .. }
            | Self::PoolKindNotSupported { .. }
            | Self::PoolAlreadyLocked { .. }
            | Self::ShareTooSmall { .. }
            | Self::AmountsOfOneAsset { .. }
            | Self::NoPendingFees { .. }
            | Self::NoCommunityFees { .. }
            | Self::FeeDiscountSignerUnchanged { .. }
            | Self::OtcStorageDepositTooSmall { .. }
            | Self::OtcAuthorizedKeyUnchanged { .. }
            | Self::InsufficientOtcBalance { .. }
            | Self::StakingContractUnchanged { .. }
            | Self::StakingTokenChange { .. }
            | Self::RouteOfStakingToken { .. }
            | Self::RouteNotToStakingToken { .. }
            | Self::OracleFeeNotInAsset { .. }
            | Self::NoProtocolFees { .. }
            | Self::ProtocolFeesBelowOracleFee { .. } => None,
        };
        let report = Report::new(self);
        match suggestion {
            Some(suggestion) => report.suggestion(suggestion),
            None => report,
        }
    }
}

/// What's wrong with fees, in the user's terms: the shared validation counts
/// in millionths
pub fn fee_configuration_problem(error: FeeConfigurationError) -> String {
    match error {
        FeeConfigurationError::InvalidFeeAmount(FeeAmountError::FixedFeeTooHigh)
        | FeeConfigurationError::ReceiverFeeTooHigh => {
            "every fee must be less than 100%".to_string()
        }
        FeeConfigurationError::InvalidFeeAmount(FeeAmountError::ScheduleStartNotBeforeEnd) => {
            "a fee schedule must start before it ends".to_string()
        }
        FeeConfigurationError::InvalidFeeAmount(FeeAmountError::ScheduledFeeNotDecreasing) => {
            "a scheduled fee must decrease, so its start fee must be higher than its end fee"
                .to_string()
        }
        FeeConfigurationError::InvalidFeeAmount(FeeAmountError::ScheduledStartFeeTooHigh) => {
            "a scheduled fee must start below 100%".to_string()
        }
        FeeConfigurationError::InvalidFeeAmount(
            FeeAmountError::DynamicMinNotBelowMax
            | FeeAmountError::DynamicMaxTooHigh
            | FeeAmountError::DynamicFeeNotImplemented,
        ) => "dynamic fees aren't supported".to_string(),
        FeeConfigurationError::TooManyReceivers => {
            format!("a pool can have at most {MAX_FEE_RECEIVERS} fee receivers")
        }
        FeeConfigurationError::TotalFeeTooHigh => {
            "the fees must add up to less than 50%".to_string()
        }
        FeeConfigurationError::ProtocolFeeReceiverSet => format!(
            "{PROTOCOL_FEE_RECEIVER_ID} collects the protocol fee, so it can't be a fee receiver"
        ),
        FeeConfigurationError::AccountReinvests => {
            "only liquidity providers can reinvest their fees".to_string()
        }
    }
}

/// Where a contract panicked, for hints that suggest a command or name the dex
pub struct FailureContext<'a> {
    pub panic_message: &'a str,
    /// Known for transactions, which have a signer and a chosen connection
    pub signer_and_connection: Option<(&'a AccountId, &'a str)>,
    pub dex_id: Option<&'a DexId>,
}

/// The engine's panic for a dex id without code
pub const DEX_CODE_NOT_FOUND: &str = "Dex code not found";
/// near-sdk's panic when a contract that needs initialization has no state
pub const NOT_INITIALIZED: &str = "The contract is not initialized";
/// near-sdk's panic when a contract's code can't read its state
pub const UNREADABLE_STATE: &str = "Cannot deserialize the contract state.";

struct ContractPanicHint {
    /// Part of the panic message as the contract sources spell it
    message_fragment: &'static str,
    hint: fn(&FailureContext) -> String,
}

const CONTRACT_PANIC_HINTS: &[ContractPanicHint] = &[
    ContractPanicHint {
        message_fragment: "Contract is paused",
        hint: |_| {
            format!(
                "{ENGINE_ACCOUNT_ID} was paused after the checks before signing. Nothing changes until {} unpauses it",
                CAN_PAUSE.join(" or ")
            )
        },
    },
    ContractPanicHint {
        message_fragment: "Only authorized accounts can pause the contract",
        hint: |_| {
            format!(
                "Only {} can pause or unpause {ENGINE_ACCOUNT_ID}",
                CAN_PAUSE.join(" and ")
            )
        },
    },
    ContractPanicHint {
        message_fragment: " is not registered for ",
        hint: |context| {
            // "Asset {asset_id} is not registered for Account({account_id})" or "… for Dex({dex_id})"
            let unregistered = context
                .panic_message
                .split_once("Asset ")
                .and_then(|(_, rest)| rest.split_once(" is not registered for "))
                .map(|(asset_id, owner)| {
                    let owner = owner
                        .trim_start_matches("Account(")
                        .trim_start_matches("Dex(")
                        .trim_end_matches(')');
                    (asset_id.to_string(), owner.to_string())
                });
            match (unregistered, context.signer_and_connection) {
                (Some((asset_id, owner)), Some((signer_id, connection_name))) => {
                    let mut command = vec![
                        "near".to_string(),
                        "intear-dex-management".to_string(),
                        "engine".to_string(),
                        "assets".to_string(),
                        "register".to_string(),
                        signer_id.to_string(),
                        asset_id,
                    ];
                    if owner != signer_id.as_str() {
                        command.extend(["--for".to_string(), owner]);
                    }
                    command.extend(["network-config".to_string(), connection_name.to_string()]);
                    format!(
                        "Register the asset first:\n    {}",
                        shell_words::join(command)
                    )
                }
                _ => "Register the asset first with `engine assets register`".to_string(),
            }
        },
    },
    ContractPanicHint {
        message_fragment: ") exceeds total (",
        hint: |context| match (context.dex_id, context.signer_and_connection) {
            // Calls of a dex charge its storage balance as well as the signer's
            (Some(dex_id), Some((signer_id, _))) => format!(
                "The storage balance of {signer_id} or of {dex_id} on {ENGINE_ACCOUNT_ID} is too small; `engine storage show` and `dex storage show` show them"
            ),
            (None, Some((signer_id, connection_name))) => format!(
                "The storage balance on {ENGINE_ACCOUNT_ID} is too small. Deposit more:\n    near intear-dex-management engine storage deposit {signer_id} '0.01 NEAR' network-config {connection_name}"
            ),
            (_, None) => format!(
                "The storage balance on {ENGINE_ACCOUNT_ID} is too small; `engine storage deposit` adds to it"
            ),
        },
    },
    ContractPanicHint {
        message_fragment: "Insufficient balance",
        hint: |context| match context.signer_and_connection {
            Some((signer_id, connection_name)) => format!(
                "Check the balances on {ENGINE_ACCOUNT_ID}:\n    near intear-dex-management engine balance {signer_id} all network-config {connection_name} now"
            ),
            None => format!("`engine balance` shows the balances on {ENGINE_ACCOUNT_ID}"),
        },
    },
    ContractPanicHint {
        message_fragment: DEX_CODE_NOT_FOUND,
        hint: |context| match context.dex_id {
            Some(dex_id) => {
                format!("There's no dex {dex_id} on {ENGINE_ACCOUNT_ID}. Check --dex")
            }
            None => format!("There's no dex with this id on {ENGINE_ACCOUNT_ID}"),
        },
    },
    ContractPanicHint {
        message_fragment: "Failed to get function",
        hint: |context| {
            let dex = context
                .dex_id
                .map_or("The dex".to_string(), |dex_id| dex_id.to_string());
            format!(
                "{dex} has no such method: it's a different kind of dex, or its code is older than this tool"
            )
        },
    },
    ContractPanicHint {
        message_fragment: "Only the trusted code deployer can deploy dex code",
        hint: |_| {
            format!(
                "`engine info` shows the trusted code deployer of {ENGINE_ACCOUNT_ID}, the only account that can deploy dex code"
            )
        },
    },
    ContractPanicHint {
        message_fragment: "Only the trusted code deployer can transfer this permission",
        hint: |_| {
            format!(
                "`engine info` shows the trusted code deployer of {ENGINE_ACCOUNT_ID}, the only account that can hand over the permission"
            )
        },
    },
    ContractPanicHint {
        message_fragment: "Contract must be paused to rescue assets",
        hint: |_| {
            format!(
                "{ENGINE_ACCOUNT_ID} was unpaused after the checks before signing; pause it again with `engine pause`, signed by {}",
                CAN_PAUSE.join(" or ")
            )
        },
    },
    ContractPanicHint {
        message_fragment: "Only the deployer can withdraw dex storage",
        hint: |context| match context.dex_id {
            Some(dex_id) => format!(
                "Only {}, which deployed {dex_id}, can withdraw its storage balance",
                dex_id.deployer
            ),
            None => {
                "Only the account that deployed a dex can withdraw its storage balance".to_string()
            }
        },
    },
    ContractPanicHint {
        message_fragment: "Method name 'swap' is reserved",
        hint: |_| "Dexes take swaps only through the engine's swap operations".to_string(),
    },
    ContractPanicHint {
        message_fragment: "Slippage error",
        hint: |_| {
            "The pool's reserves moved beyond your max slippage; check the pool with `xyk pool show` or `amp pool show`, then rerun or allow more slippage".to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "Only pool owner can",
        hint: |_| "Only the pool's owner can do this; `xyk pool show` shows it".to_string(),
    },
    ContractPanicHint {
        message_fragment: "Only the owner of the dex can",
        hint: |context| match context.dex_id {
            Some(dex_id) => format!(
                "Only {}, which deployed {dex_id}, can do this",
                dex_id.deployer
            ),
            None => "Only the account that deployed the dex can do this".to_string(),
        },
    },
    ContractPanicHint {
        message_fragment: "Pool is locked",
        hint: |_| "A locked pool keeps its fees and liquidity for good".to_string(),
    },
    ContractPanicHint {
        message_fragment: "Not enough near attached for storage",
        hint: |_| {
            "This tool attached less NEAR for the dex's storage than it needed, which is a bug in its estimate; please report it with the transaction".to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "Pool not found",
        hint: |_| {
            "`xyk pools count` or `amp pools count` shows how many pools there are".to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "User has not registered using register_liquidity",
        hint: |_| {
            "Public xyk pools and amp pools need a registration before liquidity; `liquidity add` adds it"
                .to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "Not enough shares to remove",
        hint: |_| {
            "`xyk liquidity show` or `amp liquidity show` shows the shares of an account"
                .to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "that anyone can claim",
        hint: |_| {
            "Community fees come from pools that name the account as community:<account>, in the assets of its payout".to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "is less than the minimum bound",
        hint: |_| format!("Storage deposits on {ENGINE_ACCOUNT_ID} must be at least 0.005 NEAR"),
    },
    ContractPanicHint {
        message_fragment: "Amount exceeds storage used",
        hint: |_| {
            "That's more than the available storage balance; `engine storage show` shows it"
                .to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "Not enough storage deposit",
        hint: |_| {
            "The storage balance on the OTC dex is too small; `otc account` shows it and `otc storage-deposit` adds to it"
                .to_string()
        },
    },
    ContractPanicHint {
        message_fragment: "Storage not registered for",
        hint: |_| {
            "The account has no storage balance on the OTC dex; `otc storage-deposit` makes one"
                .to_string()
        },
    },
];

/// Messages of the token standards' reference implementations, which most
/// token contracts use
const TOKEN_STANDARD_PANIC_HINTS: &[ContractPanicHint] = &[ContractPanicHint {
    message_fragment: " is not registered",
    hint: |_| {
        "The receiver has no storage on the token contract, so it can't receive the tokens. It needs a storage_deposit there first".to_string()
    },
}];

/// Messages of near-sdk itself, which contracts don't spell out
const NEAR_SDK_PANIC_HINTS: &[ContractPanicHint] = &[
    ContractPanicHint {
        message_fragment: NOT_INITIALIZED,
        hint: |_| {
            "The dex has code but no state yet; `xyk init` or `amp init` creates it".to_string()
        },
    },
    ContractPanicHint {
        message_fragment: UNREADABLE_STATE,
        hint: |_| {
            "The dex's code can't read its state, which was stored by code with another layout"
                .to_string()
        },
    },
];

pub fn contract_panic_hint(context: &FailureContext) -> Option<String> {
    CONTRACT_PANIC_HINTS
        .iter()
        .chain(TOKEN_STANDARD_PANIC_HINTS)
        .chain(NEAR_SDK_PANIC_HINTS)
        .find(|hint| context.panic_message.contains(hint.message_fragment))
        .map(|hint| (hint.hint)(context))
}

/// Rust panics start with their location, which changes with every build, so
/// messages are shown and matched without it. A dex's panic comes inside the
/// engine's, with a location of its own after "Dex panicked: ".
fn without_panic_location(message: &str) -> String {
    let mut message = message.to_string();
    while let Some((before_location, after_location)) =
        message
            .split_once("panicked at ")
            .and_then(|(before_location, rest)| {
                rest.split_once(":\n")
                    .map(|(_location, after_location)| (before_location, after_location))
            })
    {
        message = format!("{before_location}{after_location}");
    }
    message
}

/// The panic message of an execution error from a transaction outcome
pub fn panic_message_of_execution_error(execution_error: &str) -> String {
    without_panic_location(
        execution_error
            .strip_prefix("Smart contract panicked: ")
            .unwrap_or(execution_error),
    )
}

/// The panic message inside an error text that quotes it as an escaped Rust
/// string, like near-cli-rs's transaction errors and RPC view errors do
pub fn panic_message_in_error_text(error_text: &str) -> Option<String> {
    let (_, escaped_message) = error_text
        .split_once("Smart contract panicked: ")
        .or_else(|| error_text.split_once("panic_msg: \""))?;
    let mut message = String::new();
    let mut characters = escaped_message.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => break,
            '\\' => match characters.next() {
                Some('n') => message.push('\n'),
                Some('t') => message.push('\t'),
                Some(escaped_character) => message.push(escaped_character),
                None => break,
            },
            character => message.push(character),
        }
    }
    Some(without_panic_location(&message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_fragment_is_still_in_the_contract_sources() {
        let contract_sources = [
            include_str!("../../src/lib.rs"),
            include_str!("../../src/internal_operations.rs"),
            include_str!("../../src/internal_asset_operations.rs"),
            include_str!("../../src/storage_management.rs"),
            include_str!("../../src/rescue.rs"),
            include_str!("../../dexes/xyk/src/lib.rs"),
            include_str!("../../dexes/xyk/types/src/lib.rs"),
            include_str!("../../dexes/otc/src/lib.rs"),
            include_str!("../../dexes/amp/src/lib.rs"),
        ]
        .concat();
        for hint in CONTRACT_PANIC_HINTS {
            assert!(
                contract_sources.contains(hint.message_fragment),
                "The contracts no longer panic with \"{}\"; update its hint",
                hint.message_fragment
            );
        }
    }

    #[test]
    fn panic_messages_lose_prefix_location_and_escapes() {
        assert_eq!(
            panic_message_in_error_text(
                "Error: An error occurred during a `FunctionCall` action.\nExecutionError(\"Smart contract panicked: Contract is paused\")"
            )
            .as_deref(),
            Some("Contract is paused")
        );
        assert_eq!(
            panic_message_in_error_text(
                "wasm execution failed with error: HostError(GuestPanic { panic_msg: \"panicked at src/internal_operations.rs:463:48:\\nDex code not found\" })"
            )
            .as_deref(),
            Some("Dex code not found")
        );
        assert_eq!(
            panic_message_of_execution_error(
                "Smart contract panicked: panicked at src/lib.rs:12:5:\nAsset near is not registered for Account(bob.near)"
            ),
            "Asset near is not registered for Account(bob.near)"
        );
        assert_eq!(
            panic_message_of_execution_error(
                "Smart contract panicked: panicked at src/internal_operations.rs:113:23:\nFailed to call function 'add_liquidity': [slimedragon.near/xyk] Dex panicked: panicked at src/lib.rs:896:27:\nPool not found"
            ),
            "Failed to call function 'add_liquidity': [slimedragon.near/xyk] Dex panicked: Pool not found"
        );
    }

    #[test]
    fn unregistered_asset_hint_is_a_runnable_command() {
        let signer_id: AccountId = "alice.near".parse().unwrap();
        let hint = contract_panic_hint(&FailureContext {
            panic_message: "Asset nep141:usdt.tether-token.near is not registered for Account(bob.near)",
            signer_and_connection: Some((&signer_id, "mainnet")),
            dex_id: None,
        });
        assert_eq!(
            hint.as_deref(),
            Some(
                "Register the asset first:\n    near intear-dex-management engine assets register alice.near nep141:usdt.tether-token.near --for bob.near network-config mainnet"
            )
        );
    }
}
