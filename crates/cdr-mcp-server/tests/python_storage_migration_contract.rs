use std::path::{Path, PathBuf};
use std::sync::Arc;

use cdr_mcp_server::oauth::{OAuthProvider, OAuthProviderConfig, RefreshExchangeRequest};
use cdr_mcp_server::oauth_store::{OAuthStore, OAuthStoreLimits};
use serde_json::Value;
use url::Url;

const CLIENT_ID: &str = "migration-fixture-client";
const CLIENT_SECRET: &str = "migration-fixture-client-secret-not-production";
const ACCESS_TOKEN: &str = "migration-fixture-python-access";
const REFRESH_TOKEN: &str = "migration-fixture-python-refresh";
const RESOURCE: &str = "https://simdorei.duckdns.org/mcp";
const FIXTURE_SQL: &str = include_str!("../../../fixtures/parity/current_python_oauth_store.sql");

struct FixtureDatabase {
    path: PathBuf,
    _temp: tempfile::TempDir,
}

impl FixtureDatabase {
    fn load() -> Self {
        let temp = tempfile::tempdir().expect("temporary directory");
        let path = temp.path().join("python-oauth-store.sqlite3");
        load_fixture(&path).expect("load Python OAuthStore fixture");
        Self { path, _temp: temp }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

fn load_fixture(path: &Path) -> rusqlite::Result<()> {
    let connection = rusqlite::Connection::open(path)?;
    connection.execute_batch(FIXTURE_SQL)?;
    Ok(())
}

fn provider_config() -> OAuthProviderConfig {
    OAuthProviderConfig {
        public_base_url: Url::parse("https://simdorei.duckdns.org").expect("static URL is valid"),
        owner_token: "an-owner-secret-with-at-least-24-bytes".to_owned(),
        access_token_seconds: 3_600,
        refresh_token_seconds: 2_592_000,
        pending_authorization_limit: 100,
        authorization_code_limit: 1_024,
        authorization_code_per_client_limit: 64,
    }
}

fn store_limits() -> OAuthStoreLimits {
    OAuthStoreLimits {
        max_clients: 500,
        max_token_families: 256,
        max_token_families_per_client: 16,
        max_refresh_history_global: 65_536,
        max_refresh_history_per_family: 1_024,
    }
}

fn open_provider(path: &Path) -> OAuthProvider {
    OAuthProvider::new(
        Arc::new(OAuthStore::open(path, store_limits()).expect("open store")),
        provider_config(),
    )
    .expect("create provider")
}

fn client_payload(path: &Path) -> Value {
    let connection = rusqlite::Connection::open(path).expect("open SQLite database");
    let payload: String = connection
        .query_row(
            "SELECT payload FROM oauth_clients WHERE client_id = ?1",
            [CLIENT_ID],
            |row| row.get(0),
        )
        .expect("fixture client payload");
    serde_json::from_str(&payload).expect("client payload JSON")
}

fn refresh_request(refresh_token: &str) -> RefreshExchangeRequest {
    RefreshExchangeRequest {
        client_id: CLIENT_ID.to_owned(),
        client_secret: CLIENT_SECRET.to_owned(),
        refresh_token: refresh_token.to_owned(),
        scopes: Vec::new(),
        resource: RESOURCE.to_owned(),
    }
}

#[tokio::test]
async fn python_oauth_store_migration_preserves_tokens_and_rotates_refresh() {
    let database = FixtureDatabase::load();
    let original_payload = client_payload(database.path());
    let provider = open_provider(database.path());

    let access = provider
        .authenticate_access(ACCESS_TOKEN)
        .await
        .expect("authenticate fixture access")
        .expect("fixture access is present");
    assert_eq!(access.client_id, CLIENT_ID);
    assert_eq!(access.scopes, vec!["files:read", "files:write"]);
    assert_eq!(access.resource.as_deref(), Some(RESOURCE));
    assert_eq!(access.subject.as_deref(), Some("owner"));

    let wrong_secret = RefreshExchangeRequest {
        client_secret: "wrong-client-secret-not-production".to_owned(),
        ..refresh_request(REFRESH_TOKEN)
    };
    assert!(provider.exchange_refresh(wrong_secret).await.is_err());
    assert!(
        provider
            .authenticate_access(ACCESS_TOKEN)
            .await
            .expect("authenticate after wrong secret")
            .is_some()
    );
    assert_eq!(client_payload(database.path()), original_payload);

    let rotated = provider
        .exchange_refresh(refresh_request(REFRESH_TOKEN))
        .await
        .expect("rotate fixture refresh token");
    assert_ne!(rotated.access_token, ACCESS_TOKEN);
    assert_ne!(rotated.refresh_token, REFRESH_TOKEN);
    assert_eq!(rotated.token_type, "Bearer");
    assert_eq!(rotated.expires_in, 3_600);
    assert_eq!(rotated.scope, "files:read files:write");
    assert_eq!(client_payload(database.path()), original_payload);

    drop(provider);
    let reopened = open_provider(database.path());
    assert!(
        reopened
            .authenticate_access(&rotated.access_token)
            .await
            .expect("authenticate rotated access")
            .is_some()
    );
    let reopened_store = OAuthStore::open(database.path(), store_limits()).expect("reopen store");
    assert!(
        reopened_store
            .load_refresh_token(&rotated.refresh_token)
            .expect("load rotated refresh token")
            .is_some()
    );
    assert_eq!(client_payload(database.path()), original_payload);

    let replay = reopened
        .exchange_refresh(refresh_request(REFRESH_TOKEN))
        .await
        .expect_err("spent refresh token must be rejected");
    assert!(format!("{replay:?}").contains("InvalidGrant"));
    assert!(
        reopened
            .authenticate_access(&rotated.access_token)
            .await
            .expect("authenticate successor after replay")
            .is_none()
    );
}
