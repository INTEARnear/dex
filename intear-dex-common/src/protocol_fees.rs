use std::collections::HashMap;

use near_sdk::near;

use crate::{AssetId, TokenAmount};

#[derive(Clone, Default, PartialEq, Eq, Debug)]
#[near(serializers=[borsh])]
pub struct ProtocolFees(pub HashMap<AssetId, TokenAmount>);

impl ProtocolFees {
    pub fn add(&mut self, asset_id: AssetId, amount: TokenAmount) {
        if amount.is_zero() {
            return;
        }
        let fee = self.0.entry(asset_id).or_default();
        *fee = fee.checked_add(amount).expect("Protocol fee overflow");
    }

    pub fn merge(&mut self, other: ProtocolFees) {
        for (asset_id, amount) in other.0 {
            self.add(asset_id, amount);
        }
    }

    #[cfg(feature = "dex")]
    pub fn take_protocol_share(
        &mut self,
        asset_id: &AssetId,
        dex_protocol_fee: TokenAmount,
    ) -> TokenAmount {
        if !crate::env::protocol_fee_enabled_for_asset(asset_id) {
            return dex_protocol_fee;
        }
        let engine_fee = TokenAmount::new(dex_protocol_fee.get().checked_div(2).unwrap());
        self.add(asset_id.clone(), engine_fee);
        dex_protocol_fee.checked_sub(engine_fee).unwrap()
    }
}
