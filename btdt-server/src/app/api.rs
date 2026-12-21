use crate::app::get_from_cache::GetFromCacheResponse;
use biscuit_auth::builder_ext::AuthorizerExt;
use biscuit_auth::macros::authorizer;
use biscuit_auth::{Biscuit, PrivateKey};
use btdt::cache::cache_dispatcher::CacheDispatcher;
use btdt::cache::{Cache, Compression};
use btdt::util::close::Close;
use poem::http::StatusCode;
use poem::{Body, FromRequest, RequestBody};
use poem_openapi::auth::Bearer;
use poem_openapi::param::{Path, Query};
use poem_openapi::payload::{PlainText, Response};
use poem_openapi::{OpenApi, OpenApiService, SecurityScheme};
use std::collections::HashMap;
use std::future::ready;
use tokio::task::spawn_blocking;
use tokio_util::io::SyncIoBridge;

pub struct Api {
    caches: HashMap<String, CacheDispatcher>,
    private_key: PrivateKey,
}

pub fn create_openapi_service(
    caches: HashMap<String, CacheDispatcher>,
    private_key: PrivateKey,
) -> OpenApiService<Api, ()> {
    OpenApiService::new(
        Api {
            caches,
            private_key,
        },
        "btdt server API",
        "0.1",
    )
}

enum Operation {
    GetFromCache,
    PutIntoCache,
}

impl Operation {
    fn as_str(&self) -> &str {
        match self {
            Operation::GetFromCache => "get",
            Operation::PutIntoCache => "put",
        }
    }
}

#[derive(SecurityScheme)]
#[oai(
    ty = "bearer",
    key_in = "header",
    key_name = "Authorization",
    bearer_format = "Biscuit"
)]
struct BiscuitBearerAuth(Bearer);

impl BiscuitBearerAuth {
    fn authorize(
        &self,
        operation: Operation,
        cache_id: &str,
        private_key: &PrivateKey,
    ) -> Result<(), poem::Error> {
        let token = Biscuit::from_base64(&self.0.token, private_key.public()).map_err(|err| {
            poem::Error::from_string(
                format!("Failed to parse authorization token: {err}"),
                StatusCode::UNAUTHORIZED,
            )
        })?;

        let mut authorizer = authorizer!(
            r#"operation({operation}); cache({cache_id});"#,
            operation = operation.as_str(),
            cache_id = cache_id
        )
        .time()
        .allow_all()
        .build(&token)
        .expect("Failed to create authorizer");
        authorizer
            .authorize()
            .map_err(|_| poem::Error::from_string("Access forbidden", StatusCode::FORBIDDEN))?;

        Ok(())
    }
}

struct CompressionHeader(Compression);

impl FromRequest<'_> for CompressionHeader {
    fn from_request(
        req: &poem::Request,
        _: &mut RequestBody,
    ) -> impl Future<Output = Result<Self, poem::Error>> + Send {
        ready(
            req.content_type()
                .map(|content_type| {
                    content_type
                        .strip_prefix("application/x-tar")
                        .ok_or_else(|| {
                            poem::Error::from_string(
                                "Invalid content type, expected application/x-tar",
                                StatusCode::BAD_REQUEST,
                            )
                        })
                })
                .unwrap_or(Ok(""))
                .and_then(|suffix| {
                    Compression::try_from(suffix)
                        .map_err(|err| {
                            poem::Error::from_string(
                                format!("Invalid content type suffix: {err}"),
                                StatusCode::BAD_REQUEST,
                            )
                        })
                        .map(CompressionHeader)
                }),
        )
    }
}

impl From<CompressionHeader> for Compression {
    fn from(header: CompressionHeader) -> Self {
        header.0
    }
}

#[OpenApi]
impl Api {
    /// Health check endpoint
    ///
    /// Returns a simple "OK" response to indicate that the server is running.
    #[oai(path = "/health", method = "get")]
    async fn health(&self) -> PlainText<String> {
        PlainText("OK".to_string())
    }

    /// Returns the data stored under the first given key found in the cache. If none
    /// of the keys is found, 204 "no content" is returned.
    #[oai(path = "/caches/:cache_id", method = "get")]
    async fn get_from_cache(
        &self,
        cache_id: Path<String>,
        key: Query<Vec<String>>,
        auth: BiscuitBearerAuth,
    ) -> Result<GetFromCacheResponse, poem::Error> {
        auth.authorize(Operation::GetFromCache, &cache_id.0, &self.private_key)?;
        Ok(match self.caches.get(&cache_id.0) {
            Some(cache) => {
                match cache
                    .get(&key.0.iter().map(String::as_ref).collect::<Vec<_>>())
                    .map_err(poem::error::InternalServerError)?
                {
                    None => GetFromCacheResponse::CacheMiss,
                    Some(cache_hit) => cache_hit.into(),
                }
            }
            None => GetFromCacheResponse::CacheNotFound,
        })
    }

    /// Stores the data under all the given keys in the cache.
    #[oai(path = "/caches/:cache_id", method = "put")]
    async fn put_into_cache(
        &self,
        cache_id: Path<String>,
        key: Query<Vec<String>>,
        body: Body,
        auth: BiscuitBearerAuth,
        compression: CompressionHeader,
    ) -> Result<Response<()>, poem::Error> {
        auth.authorize(Operation::PutIntoCache, &cache_id, &self.private_key)?;
        Ok(match self.caches.get(&cache_id.0) {
            Some(cache) => {
                let mut writer = cache
                    .set(
                        &key.0.iter().map(String::as_ref).collect::<Vec<_>>(),
                        compression.into(),
                    )
                    .map_err(poem::error::InternalServerError)?;
                let mut sync_reader = SyncIoBridge::new(body.into_async_read());
                spawn_blocking(move || {
                    std::io::copy(&mut sync_reader, &mut writer)?;
                    writer.close()
                })
                .await
                .map_err(poem::error::InternalServerError)?
                .map_err(poem::error::InternalServerError)?;
                Response::new(()).status(StatusCode::NO_CONTENT)
            }
            None => Response::new(()).status(StatusCode::NOT_FOUND),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use biscuit_auth::Biscuit;
    use biscuit_auth::macros::{biscuit, block};
    use btdt::cache::local::LocalCache;
    use btdt::storage::in_memory::InMemoryStorage;
    use poem::Route;
    use poem::http::StatusCode;
    use poem::test::TestClient;
    use poem::web::headers::Authorization;
    use poem::web::headers::authorization::Bearer;
    use poem_openapi::auth;
    use tempfile::tempdir;

    struct TestFixture {
        #[allow(unused)]
        tempdir: tempfile::TempDir,
        client: TestClient<Route>,
        auth_token: Biscuit,
    }

    impl Default for TestFixture {
        fn default() -> Self {
            let tempdir = tempdir().unwrap();
            let caches: HashMap<String, CacheDispatcher> = HashMap::from([(
                "test-cache".to_string(),
                CacheDispatcher::InMemory(LocalCache::new(InMemoryStorage::new())),
            )]);
            let private_key = PrivateKey::new();
            let auth_token = biscuit!("").build(&private_key).unwrap();
            let api_service = OpenApiService::new(
                Api {
                    caches,
                    private_key,
                },
                "btdt-server",
                "1.0",
            );
            let app = Route::new().nest("/", api_service);
            TestFixture {
                tempdir,
                client: TestClient::new(app),
                auth_token,
            }
        }
    }

    trait BiscuitTestExt {
        fn to_header(&self) -> Authorization<Bearer>;
    }

    impl BiscuitTestExt for Biscuit {
        fn to_header(&self) -> Authorization<Bearer> {
            Authorization::bearer(&self.to_base64().unwrap()).unwrap()
        }
    }

    #[tokio::test]
    async fn health_endpoint_returns_200() {
        let fixture = TestFixture::default();
        let resp = fixture.client.get("/health").send().await;
        resp.assert_status(StatusCode::OK);
    }

    #[tokio::test]
    async fn get_on_caches_endpoint_returns_404_for_non_existent_repository() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .get("/caches/nonexistent")
            .query("key", &"some-key")
            .typed_header(fixture.auth_token.to_header())
            .send()
            .await;
        resp.assert_status(StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn get_on_caches_endpoint_returns_401_without_authorization_token() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .get("/caches/test-cache")
            .query("key", &"some-key")
            .send()
            .await;
        resp.assert_status(StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn get_on_caches_endpoint_returns_403_without_required_permission() {
        let fixture = TestFixture::default();
        let attenuated_token = fixture
            .auth_token
            .append(block!(
                r#"check if operation({operation}); check if cache("other-cache");"#,
                operation = Operation::GetFromCache.as_str()
            ))
            .unwrap();
        let resp = fixture
            .client
            .get("/caches/test-cache")
            .query("key", &"some-key")
            .typed_header(attenuated_token.to_header())
            .send()
            .await;
        resp.assert_status(StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn get_on_caches_endpoint_returns_204_for_non_existent_keys() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .get("/caches/test-cache")
            .query("key", &"non-existent-0")
            .query("key", &"non-existent-1")
            .typed_header(fixture.auth_token.to_header())
            .send()
            .await;
        resp.assert_status(StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn put_on_caches_endpoint_returns_404_for_non_existent_repository() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .put("/caches/nonexistent")
            .query("key", &"some-key")
            .typed_header(fixture.auth_token.to_header())
            .send()
            .await;
        resp.assert_status(StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn put_on_caches_endpoint_returns_204() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .put("/caches/test-cache")
            .query("key", &"test-key")
            .typed_header(fixture.auth_token.to_header())
            .body("test-value")
            .send()
            .await;
        resp.assert_status(StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn put_on_caches_endpoint_returns_401_without_authorization_token() {
        let fixture = TestFixture::default();
        let resp = fixture
            .client
            .put("/caches/test-cache")
            .query("key", &"test-key")
            .body("test-value")
            .send()
            .await;
        resp.assert_status(StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn put_on_caches_endpoint_returns_403_without_required_permission() {
        let fixture = TestFixture::default();
        let attenuated_token = fixture
            .auth_token
            .append(block!(
                r#"check if operation({operation}); check if cache("other-cache");"#,
                operation = Operation::PutIntoCache.as_str()
            ))
            .unwrap();
        let resp = fixture
            .client
            .put("/caches/test-cache")
            .query("key", &"test-key")
            .typed_header(attenuated_token.to_header())
            .body("test-value")
            .send()
            .await;
        resp.assert_status(StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn roundtrip_caches_endpoint() {
        for compression in [Compression::Uncompressed, Compression::Brotli] {
            let content_type = format!(
                "application/x-tar{}",
                compression.mime_structured_syntax_suffix()
            );
            let fixture = TestFixture::default();
            let put_resp = fixture
                .client
                .put("/caches/test-cache")
                .query("key", &"test-key-0")
                .query("key", &"test-key-1")
                .typed_header(fixture.auth_token.to_header())
                .header("Content-Type", &content_type)
                .body("test-value")
                .send()
                .await;
            put_resp.assert_status(StatusCode::NO_CONTENT);

            let get_resp = fixture
                .client
                .get("/caches/test-cache")
                .query("key", &"test-key")
                .query("key", &"test-key-0")
                .typed_header(fixture.auth_token.to_header())
                .send()
                .await;
            get_resp.assert_status(StatusCode::OK);
            get_resp.assert_header("Content-Type", &content_type);
            get_resp.assert_text("test-value").await;

            let get_resp = fixture
                .client
                .get("/caches/test-cache")
                .query("key", &"test-key")
                .query("key", &"test-key-1")
                .typed_header(fixture.auth_token.to_header())
                .send()
                .await;
            get_resp.assert_status(StatusCode::OK);
            get_resp.assert_header("Content-Type", &content_type);
            get_resp.assert_text("test-value").await;
        }
    }

    #[test]
    fn test_bearer_auth_all_operations_allowed_with_unattenuated_token() {
        let private_key = PrivateKey::new();
        let token = biscuit!("").build(&private_key).unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::GetFromCache, "some-cache", &private_key)
                .is_ok()
        );
        assert!(
            auth.authorize(Operation::PutIntoCache, "some-cache", &private_key)
                .is_ok()
        );
    }

    #[test]
    fn test_bearer_auth_allows_attenuating_put_operation() {
        let private_key = PrivateKey::new();
        let token = biscuit!(
            "check if operation({operation});",
            operation = Operation::GetFromCache.as_str()
        )
        .build(&private_key)
        .unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::GetFromCache, "some-cache", &private_key)
                .is_ok()
        );
        assert!(
            auth.authorize(Operation::PutIntoCache, "some-cache", &private_key)
                .is_err()
        );
    }

    #[test]
    fn test_bearer_auth_allows_attenuating_get_operation() {
        let private_key = PrivateKey::new();
        let token = biscuit!(
            "check if operation({operation});",
            operation = Operation::PutIntoCache.as_str()
        )
        .build(&private_key)
        .unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::PutIntoCache, "some-cache", &private_key)
                .is_ok()
        );
        assert!(
            auth.authorize(Operation::GetFromCache, "some-cache", &private_key)
                .is_err()
        );
    }

    #[test]
    fn test_bearer_auth_allows_attenuating_cache_id() {
        let private_key = PrivateKey::new();
        let token = biscuit!(r#"check if cache("access-granted");"#)
            .build(&private_key)
            .unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::GetFromCache, "access-granted", &private_key)
                .is_ok()
        );
        assert!(
            auth.authorize(Operation::GetFromCache, "access-denied", &private_key)
                .is_err()
        );
    }

    #[test]
    fn test_bearer_auth_allows_time_limit_on_token() {
        let private_key = PrivateKey::new();

        let expired_token = biscuit!(r#"check if time($time), $time <= 1970-01-01T00:00:00Z;"#)
            .build(&private_key)
            .unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: expired_token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::GetFromCache, "cache-id", &private_key)
                .is_err()
        );

        let fresh_token = biscuit!(r#"check if time($time), $time <= 9999-12-31T23:59:59Z;"#)
            .build(&private_key)
            .unwrap();
        let auth = BiscuitBearerAuth(auth::Bearer {
            token: fresh_token.to_base64().unwrap(),
        });
        assert!(
            auth.authorize(Operation::GetFromCache, "cache-id", &private_key)
                .is_ok()
        );
    }
}
