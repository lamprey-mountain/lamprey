use std::str::FromStr;

use lamprey_common::v1::types::oauth::OauthCodeChallengeMethod;

#[test]
fn code_challenge_method_from_str_and_display() {
    assert_eq!(
        OauthCodeChallengeMethod::from_str("S256").unwrap(),
        OauthCodeChallengeMethod::S256
    );
    assert_eq!(
        OauthCodeChallengeMethod::from_str("plain").unwrap(),
        OauthCodeChallengeMethod::Plain
    );
    assert!(OauthCodeChallengeMethod::from_str("s256").is_err());
    assert!(OauthCodeChallengeMethod::from_str("PLAIN").is_err());

    assert_eq!(OauthCodeChallengeMethod::S256.to_string(), "S256");
    assert_eq!(OauthCodeChallengeMethod::Plain.to_string(), "plain");
}

#[cfg(feature = "serde")]
#[test]
fn code_challenge_method_serde_roundtrip() {
    assert_eq!(
        serde_json::to_string(&OauthCodeChallengeMethod::S256).unwrap(),
        "\"S256\""
    );
    assert_eq!(
        serde_json::to_string(&OauthCodeChallengeMethod::Plain).unwrap(),
        "\"plain\""
    );

    assert_eq!(
        serde_json::from_str::<OauthCodeChallengeMethod>("\"S256\"").unwrap(),
        OauthCodeChallengeMethod::S256
    );
    assert_eq!(
        serde_json::from_str::<OauthCodeChallengeMethod>("\"s256\"").unwrap(),
        OauthCodeChallengeMethod::S256
    );
    assert_eq!(
        serde_json::from_str::<OauthCodeChallengeMethod>("\"plain\"").unwrap(),
        OauthCodeChallengeMethod::Plain
    );
    assert!(serde_json::from_str::<OauthCodeChallengeMethod>("\"PLAIN\"").is_err());
}

#[cfg(feature = "serde")]
#[test]
fn discovery_metadata_serializes_uppercase_s256() {
    use lamprey_common::v1::types::oauth::{
        AuthServerMetadata, OauthAuthMethod, OauthGrantType, OauthResponseType, OidcDiscovery,
    };
    use url::Url;

    let url = |s: &str| Url::parse(s).unwrap();
    let methods = vec![
        OauthCodeChallengeMethod::S256,
        OauthCodeChallengeMethod::Plain,
    ];

    let auth_server = AuthServerMetadata {
        issuer: url("https://chat.example.com"),
        authorization_response_iss_parameter_supported: true,
        registration_endpoint: None,
        authorization_endpoint: url("https://chat.example.com/authorize"),
        device_authorization_endpoint: url("https://chat.example.com/api/v1/oauth/device/start"),
        token_endpoint: url("https://chat.example.com/api/v1/oauth/token"),
        jwks_uri: url("https://chat.example.com/api/v1/.well-known/jwks.json"),
        scopes_supported: vec!["openid".to_string()],
        response_types_supported: vec![OauthResponseType::Code],
        grant_types_supported: vec![OauthGrantType::AuthorizationCode],
        token_endpoint_auth_methods_supported: vec![OauthAuthMethod::None],
        code_challenge_methods_supported: methods.clone(),
    };
    let auth_server_json = serde_json::to_value(&auth_server).unwrap();
    assert_eq!(
        auth_server_json["code_challenge_methods_supported"],
        serde_json::json!(["S256", "plain"])
    );

    let oidc = OidcDiscovery {
        issuer: url("https://chat.example.com"),
        authorization_response_iss_parameter_supported: true,
        registration_endpoint: None,
        authorization_endpoint: url("https://chat.example.com/authorize"),
        device_authorization_endpoint: url("https://chat.example.com/api/v1/oauth/device/start"),
        token_endpoint: url("https://chat.example.com/api/v1/oauth/token"),
        userinfo_endpoint: url("https://chat.example.com/api/v1/oauth/userinfo"),
        jwks_uri: url("https://chat.example.com/api/v1/.well-known/jwks.json"),
        scopes_supported: vec!["openid".to_string()],
        response_types_supported: vec![OauthResponseType::Code],
        grant_types_supported: vec![OauthGrantType::AuthorizationCode],
        subject_types_supported: vec!["public".to_string()],
        id_token_signing_alg_values_supported: vec!["ES256".to_string()],
        token_endpoint_auth_methods_supported: vec![OauthAuthMethod::None],
        claims_supported: vec!["sub".to_string()],
        code_challenge_methods_supported: methods,
    };
    let oidc_json = serde_json::to_value(&oidc).unwrap();
    assert_eq!(
        oidc_json["code_challenge_methods_supported"],
        serde_json::json!(["S256", "plain"])
    );
}

#[cfg(all(feature = "serde", feature = "utoipa"))]
#[test]
fn code_challenge_method_openapi_schema_uses_rfc_values() {
    use utoipa::PartialSchema;

    let schema = serde_json::to_value(OauthCodeChallengeMethod::schema()).unwrap();
    assert_eq!(schema["enum"], serde_json::json!(["S256", "plain"]));
}
