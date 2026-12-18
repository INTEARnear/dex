#![deny(clippy::arithmetic_side_effects)]

mod amounts;
#[cfg(target_arch = "wasm32")]
mod bump_allocator;
mod fee_balances;
mod fee_discounts;
mod pools;
mod protocol_fees;
mod routes;

use std::{collections::HashMap, fmt, fmt::Display, str::FromStr};

pub use amounts::{FULL_FEE_FRACTION, FeeFraction, TokenAmount, fraction_of, mul_div};
#[cfg(target_arch = "wasm32")]
pub use bump_allocator::BumpAllocator;
#[cfg(feature = "dex")]
pub use fee_balances::FeeBalances;
pub use fee_balances::{GetPendingFeesArgs, WithdrawFeesArgs};
pub use fee_discounts::{
    FULL_FEE_DISCOUNT, FeeDiscountFraction, FeeDiscountInSwapMessage, MAX_DISCOUNTED_FEE,
};
use near_sdk::borsh;
use near_sdk::serde::{Deserialize, Deserializer, Serialize, Serializer};
use near_sdk::{AccountId, NearToken, json_types::Base64VecU8, near};
pub use pools::{
    AssetIndex, AssetWithBalance, PayoutGroupShares, PoolAssets, ProviderShares, TotalShares,
};
pub use protocol_fees::ProtocolFees;
pub use routes::{FULL_ROUTE_FRACTION, RouteFraction};

/// Request for a swap operation.
#[derive(Clone, Debug)]
#[near(serializers=[borsh, json])]
pub struct SwapRequest {
    /// Custom message to be passed to the dex. For example,
    /// it could be the pool ID or route.
    pub message: Base64VecU8,
    /// The asset the user has requested to be swapped in.
    pub asset_in: AssetId,
    /// The asset the user has requested to be swapped out.
    pub asset_out: AssetId,
    /// The amount of the asset the user has requested to be
    /// swapped. The response `amount_in` or `amount_out`
    /// must match this amount.
    pub amount: SwapRequestAmount,
    /// The account ID of the referrer.
    pub referrer: Option<AccountId>,
}

/// The swap operation was successful, release `amount_out`
/// to the user and take `amount_in` from the user.
///
/// To mark operation as unsuccessful and refund the attached
/// assets to the user, the dex must panic.
#[derive(Clone, Debug, borsh::BorshSerialize)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(
    all(feature = "abi", not(target_arch = "wasm32")),
    derive(near_sdk::borsh::BorshSchema)
)]
pub struct SwapResponse {
    pub amount_in: TokenAmount,
    pub amount_out: TokenAmount,
    pub protocol_fees: ProtocolFees,
}

impl borsh::BorshDeserialize for SwapResponse {
    fn deserialize_reader<R: std::io::Read>(reader: &mut R) -> borsh::io::Result<Self> {
        Ok(Self {
            amount_in: borsh::BorshDeserialize::deserialize_reader(reader)?,
            amount_out: borsh::BorshDeserialize::deserialize_reader(reader)?,
            protocol_fees: {
                let mut rest = Vec::new();
                reader.read_to_end(&mut rest)?;
                if rest.is_empty() {
                    ProtocolFees::default()
                } else {
                    ProtocolFees::try_from_slice(&rest)?
                }
            },
        })
    }
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh])]
pub struct DexCallRequest {
    pub attached_assets: HashMap<AssetId, TokenAmount>,
    pub args: Vec<u8>,
}

#[derive(Clone, Default, Debug, borsh::BorshSerialize)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(
    all(feature = "abi", not(target_arch = "wasm32")),
    derive(near_sdk::borsh::BorshSchema)
)]
pub struct DexCallResponse {
    pub asset_withdraw_requests: Vec<AssetWithdrawRequest>,
    pub add_storage_deposit: NearToken,
    pub response: Vec<u8>,
    pub protocol_fees: ProtocolFees,
}

impl borsh::BorshDeserialize for DexCallResponse {
    fn deserialize_reader<R: std::io::Read>(reader: &mut R) -> borsh::io::Result<Self> {
        Ok(Self {
            asset_withdraw_requests: borsh::BorshDeserialize::deserialize_reader(reader)?,
            add_storage_deposit: borsh::BorshDeserialize::deserialize_reader(reader)?,
            response: borsh::BorshDeserialize::deserialize_reader(reader)?,
            protocol_fees: {
                let mut rest = Vec::new();
                reader.read_to_end(&mut rest)?;
                if rest.is_empty() {
                    ProtocolFees::default()
                } else {
                    ProtocolFees::try_from_slice(&rest)?
                }
            },
        })
    }
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh])]
pub struct AssetWithdrawRequest {
    pub asset_id: AssetId,
    pub amount: TokenAmount,
    pub withdrawal_type: AssetWithdrawalType,
}

#[derive(Clone, Debug)]
#[near(serializers=[borsh])]
pub enum AssetWithdrawalType {
    ToInternalUserBalance(AccountId),
    ToInternalDexBalance(DexId),
    WithdrawUnderlyingAsset(AccountId),
}

#[derive(PartialEq, Eq, Hash, Clone, PartialOrd, Ord, Debug)]
#[near(serializers=[borsh])]
pub enum AssetId {
    Near,
    Nep141(AccountId),
    Nep245(AccountId, String),
    Nep171(AccountId, String),
}

impl Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Near => write!(f, "near"),
            Self::Nep141(contract_id) => write!(f, "nep141:{contract_id}"),
            Self::Nep245(contract_id, token_id) => write!(f, "nep245:{contract_id}:{token_id}"),
            Self::Nep171(contract_id, token_id) => write!(f, "nep171:{contract_id}:{token_id}"),
        }
    }
}

impl FromStr for AssetId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "near" => Ok(Self::Near),
            _ => match s.split_once(':') {
                Some(("nep141", contract_id)) => {
                    Ok(Self::Nep141(contract_id.parse().map_err(|e| {
                        format!("Invalid account id {contract_id}: {e}")
                    })?))
                }
                Some(("nep245", rest)) => {
                    if let Some((contract_id, token_id)) = rest.split_once(':') {
                        Ok(Self::Nep245(
                            contract_id
                                .parse()
                                .map_err(|e| format!("Invalid account id {contract_id}: {e}"))?,
                            token_id.to_string(),
                        ))
                    } else {
                        Err(format!("Invalid asset id: {s}"))
                    }
                }
                Some(("nep171", rest)) => {
                    if let Some((contract_id, token_id)) = rest.split_once(':') {
                        Ok(Self::Nep171(
                            contract_id
                                .parse()
                                .map_err(|e| format!("Invalid account id {contract_id}: {e}"))?,
                            token_id.to_string(),
                        ))
                    } else {
                        Err(format!("Invalid asset id: {s}"))
                    }
                }
                _ => Err(format!("Invalid asset id: {s}")),
            },
        }
    }
}

impl Serialize for AssetId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_string().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AssetId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(near_sdk::serde::de::Error::custom)
    }
}

#[cfg(feature = "abi")]
impl near_sdk::schemars::JsonSchema for AssetId {
    fn schema_name() -> String {
        "AssetId".to_string()
    }
    fn json_schema(
        generator: &mut near_sdk::schemars::r#gen::SchemaGenerator,
    ) -> near_sdk::schemars::schema::Schema {
        <String as near_sdk::schemars::JsonSchema>::json_schema(generator)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[near(serializers=[borsh, json])]
pub enum SwapRequestAmount {
    ExactIn(TokenAmount),
    ExactOut(TokenAmount),
}

#[derive(PartialEq, Eq, Hash, Clone, PartialOrd, Ord, Debug)]
#[near(serializers=[borsh])]
pub struct DexId {
    pub deployer: AccountId,
    pub id: String,
}

impl Display for DexId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.deployer, self.id)
    }
}

impl FromStr for DexId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (deployer, id) = s.split_once('/').ok_or(format!("Invalid dex id: {s}"))?;
        Ok(Self {
            deployer: deployer
                .parse()
                .map_err(|e| format!("Invalid deployer id {deployer}: {e}"))?,
            id: id.to_string(),
        })
    }
}

impl Serialize for DexId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_string().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DexId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(near_sdk::serde::de::Error::custom)
    }
}

#[cfg(feature = "abi")]
impl near_sdk::schemars::JsonSchema for DexId {
    fn schema_name() -> String {
        "DexId".to_string()
    }
    fn json_schema(
        generator: &mut near_sdk::schemars::r#gen::SchemaGenerator,
    ) -> near_sdk::schemars::schema::Schema {
        <String as near_sdk::schemars::JsonSchema>::json_schema(generator)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
#[near(serializers=[borsh, json])]
pub enum Caller {
    /// The account called the engine directly, so the call is fully authorized
    Direct(AccountId),
    /// Assets were sent to the engine with operations: a token contract called its
    /// `*_on_transfer` and claims that `alleged_sender` sent `transfer_of`, or
    /// `alleged_sender` called `deposit_near`. The alleged sender can be faked by
    /// a malicious transfer_of contract.
    OnTransfer {
        alleged_sender: AccountId,
        transfer_of: AssetId,
    },
}

impl Caller {
    pub fn alleged_account_id(&self) -> &AccountId {
        match self {
            Self::Direct(account_id) => account_id,
            Self::OnTransfer { alleged_sender, .. } => alleged_sender,
        }
    }
}

#[cfg(feature = "dex")]
pub mod env {
    use near_sdk::{AccountId, PublicKeyHandle, borsh::BorshSerialize};

    use crate::{AssetId, Caller, DexId, FeeDiscountFraction};

    mod sys {
        #[cfg_attr(target_arch = "wasm32", link(wasm_import_module = "env"))]
        unsafe extern "C" {
            pub fn caller(register_id: u64);
            pub fn dex_event(len: u64, ptr: u64);
            pub fn dex_id(register_id: u64);
            pub fn engine_contract_id(register_id: u64);
            pub fn fee_discount() -> u32;
            pub fn oracle_request(
                oracle_key_len: u64,
                oracle_key_ptr: u64,
                request_len: u64,
                request_ptr: u64,
                register_id: u64,
            ) -> u64;
            pub fn protocol_fee_enabled_for_asset(asset_id_len: u64, asset_id_ptr: u64) -> u64;
        }
    }

    const REGISTER_ID: u64 = u64::MAX;

    pub fn caller() -> Caller {
        unsafe { sys::caller(REGISTER_ID) };
        let caller = near_sdk::env::read_register(REGISTER_ID).expect("Caller not returned");
        near_sdk::borsh::from_slice(&caller).expect("Invalid caller")
    }

    pub fn dex_event<T: BorshSerialize>(event: &T) {
        let event = near_sdk::borsh::to_vec(event).expect("Failed to serialize event");
        unsafe { sys::dex_event(event.len() as u64, event.as_ptr() as u64) };
    }

    pub fn dex_id() -> DexId {
        unsafe { sys::dex_id(REGISTER_ID) };
        let dex_id = near_sdk::env::read_register(REGISTER_ID).expect("Dex ID not returned");
        near_sdk::borsh::from_slice(&dex_id).expect("Invalid dex ID")
    }

    pub fn engine_contract_id() -> AccountId {
        unsafe { sys::engine_contract_id(REGISTER_ID) };
        let engine_contract_id =
            near_sdk::env::read_register(REGISTER_ID).expect("Engine contract ID not returned");
        String::from_utf8(engine_contract_id)
            .ok()
            .and_then(|engine_contract_id| engine_contract_id.parse().ok())
            .expect("Invalid engine contract ID")
    }

    pub fn fee_discount() -> Option<FeeDiscountFraction> {
        let millionths = unsafe { sys::fee_discount() };
        (millionths != 0).then(|| FeeDiscountFraction::new(millionths))
    }

    /// The response of the oracle that has `oracle_key` to `request` for this
    /// dex, if the operations started with an `OracleRequest` of it. Anyone
    /// can be an oracle, so this must be the key of an oracle that the dex trusts.
    pub fn oracle_request(oracle_key: &PublicKeyHandle, request: Vec<u8>) -> Option<Vec<u8>> {
        let oracle_key = near_sdk::borsh::to_vec(oracle_key).expect("Failed to serialize key");
        let responded = unsafe {
            sys::oracle_request(
                oracle_key.len() as u64,
                oracle_key.as_ptr() as u64,
                request.len() as u64,
                request.as_ptr() as u64,
                REGISTER_ID,
            )
        };
        (responded == 1).then(|| {
            near_sdk::env::read_register(REGISTER_ID).expect("Oracle response not returned")
        })
    }

    pub fn protocol_fee_enabled_for_asset(asset_id: &AssetId) -> bool {
        let asset_id = near_sdk::borsh::to_vec(asset_id).expect("Failed to serialize asset ID");
        unsafe {
            sys::protocol_fee_enabled_for_asset(asset_id.len() as u64, asset_id.as_ptr() as u64)
                == 1
        }
    }
}

pub trait Dex {
    fn swap(&mut self, request: SwapRequest) -> SwapResponse;
}

#[macro_export]
macro_rules! expect {
    ($condition:expr, $message:literal $(, $fmt_args:expr)* $(,)?) => {
        if !$condition {
            ::near_sdk::env::panic_str(&::std::format!($message $(, $fmt_args)*));
        }
    };
    ($(let $pat:pat = $expr:expr),+, $message:literal $(, $fmt_args:expr)* $(,)?) => {
        let panic_message = || ::std::format!($message $(, $fmt_args)*);
        $(
            let $pat = $expr else {
                ::near_sdk::env::panic_str(&panic_message());
            };
        )+;
    };
}
