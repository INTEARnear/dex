use std::str::FromStr;

use intear_dex_types::ProtocolFeeRoute;

const EXAMPLE_ROUTE: &str = r#"{"oracle_request": {"oracle_key": "ed25519:…", "dex_id": "slimedragon.near/amp", "request": "<base64 of the request>"}, "swaps": [{"dex_id": "slimedragon.near/amp", "message": "<base64 of the swap args>", "asset_out": "nep141:<staking token>"}]}"#;

/// How protocol fees in an asset are swapped for the staking token, as the JSON that
/// `set_protocol_fee_route` takes
#[derive(Debug, Clone)]
pub struct ProtocolFeeRouteArg(pub ProtocolFeeRoute);

impl std::fmt::Display for ProtocolFeeRouteArg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let route = serde_json::to_string(&self.0).map_err(|_| std::fmt::Error)?;
        write!(f, "{route}")
    }
}

impl FromStr for ProtocolFeeRouteArg {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(s).map(Self).map_err(|error| {
            format!("Invalid route: {error}. A route looks like this: {EXAMPLE_ROUTE}")
        })
    }
}

impl interactive_clap::ToCli for ProtocolFeeRouteArg {
    type CliVariant = ProtocolFeeRouteArg;
}
