//! The skeleton of the BFF: health, upstream probes, documentation, the error envelope of unknown routes and bodies,
//! the security headers and the startup check. Same behaviour as the Express BFF it replaces.

mod support;

use actix_web::http::{header, Method};
use actix_web::test::{call_service, init_service, read_body, TestRequest};
use bff_mairie360::{app, openapi, startup};
use serial_test::serial;
use support::{assert_contract, json_of, with_env};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[actix_web::test]
#[serial]
async fn health_answers_ok_without_a_session() {
    with_env(None, async {
        let service = init_service(app()).await;
        let response = call_service(&service, TestRequest::get().uri("/health").to_request()).await;
        assert_eq!(response.headers().get(header::CACHE_CONTROL), None);
        let (status, body) = json_of(response).await;
        assert_eq!((status, body), (200, serde_json::json!({"status": "ok"})));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn check_apis_reports_every_upstream() {
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&upstream)
        .await;
    with_env(Some(&upstream.uri()), async {
        let service = init_service(app()).await;
        let (status, body) = json_of(
            call_service(&service, TestRequest::get().uri("/check_apis").to_request()).await,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["status"], "OK");
        for name in [
            "core_api",
            "project_api",
            "calendar_api",
            "message_api",
            "elearning_api",
            "auth_api",
        ] {
            assert_eq!(body[name], "Connected", "{name}");
        }
        assert_contract("GET", "/check_apis", status, &body);
    })
    .await;
    assert_eq!(
        upstream.received_requests().await.unwrap().len(),
        6,
        "one probe per upstream, in parallel"
    );
}

#[actix_web::test]
#[serial]
async fn check_apis_answers_502_when_an_upstream_is_down_or_not_configured() {
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&upstream)
        .await;
    with_env(Some(&upstream.uri()), async {
        let service = init_service(app()).await;
        let (status, body) = json_of(
            call_service(&service, TestRequest::get().uri("/check_apis").to_request()).await,
        )
        .await;
        assert_eq!(
            (status, &body["status"], &body["core_api"]),
            (502, &"Error".into(), &"Unreachable".into())
        );
        assert_contract("GET", "/check_apis", status, &body);
    })
    .await;
    with_env(None, async {
        let service = init_service(app()).await;
        let (status, body) = json_of(
            call_service(&service, TestRequest::get().uri("/check_apis").to_request()).await,
        )
        .await;
        assert_eq!(
            (status, &body["elearning_api"]),
            (502, &"Unreachable".into())
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn serves_the_committed_contract() {
    with_env(None, async {
        let service = init_service(app()).await;
        for uri in ["/openapi.json", "/swagger.json"] {
            let response = call_service(&service, TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(response.status(), 200);
            assert!(response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("application/json"));
            let served: serde_json::Value =
                serde_json::from_slice(&read_body(response).await).unwrap();
            assert_eq!(&served, openapi::document(), "{uri}");
        }
        let document = openapi::document();
        assert_eq!(document["openapi"], "3.1.0");
        assert_eq!(document["info"]["title"], "bff_mairie360");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn serves_swagger_ui_under_docs() {
    with_env(None, async {
        let service = init_service(app()).await;
        let response = call_service(&service, TestRequest::get().uri("/docs").to_request()).await;
        assert_eq!(response.status(), 301);
        assert_eq!(response.headers().get(header::LOCATION).unwrap(), "/docs/");
        let response = call_service(&service, TestRequest::get().uri("/docs/").to_request()).await;
        assert_eq!(response.status(), 200);
        // The documentation keeps Helmet's defaults only: no `default-src 'none'`, which would block Swagger UI.
        let policy = response
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(!policy.contains("default-src 'none'"), "{policy}");
        let html = String::from_utf8(read_body(response).await.to_vec()).unwrap();
        assert!(html.contains("swagger"), "{html}");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn unknown_routes_and_methods_answer_the_json_404() {
    with_env(None, async {
        let service = init_service(app()).await;
        for request in [
            TestRequest::get().uri("/nope").to_request(),
            TestRequest::post().uri("/health").to_request(),
            TestRequest::default()
                .method(Method::DELETE)
                .uri("/check_apis")
                .to_request(),
            TestRequest::get().uri("/auth/login").to_request(),
        ] {
            let response = call_service(&service, request).await;
            let policy = response
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            assert!(policy.contains("default-src 'none'"), "{policy}");
            let (status, body) = json_of(response).await;
            assert_eq!(status, 404);
            assert_eq!(body["error"]["code"], "NOT_FOUND");
            assert_eq!(body["error"]["message"], "Route not found");
            assert_eq!(body["error"]["details"], serde_json::json!([]));
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn routes_match_with_a_trailing_slash() {
    with_env(None, async {
        let service = init_service(app()).await;
        let (status, body) = json_of(
            call_service(
                &service,
                TestRequest::get().uri("/health/?probe=1").to_request(),
            )
            .await,
        )
        .await;
        assert_eq!((status, &body["status"]), (200, &"ok".into()));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn json_bodies_are_read_like_express_json() {
    with_env(None, async {
        let service = init_service(app()).await;
        let malformed = TestRequest::post()
            .uri("/anything")
            .insert_header((header::CONTENT_TYPE, "application/json"))
            .set_payload("{oops")
            .to_request();
        let (status, body) = json_of(call_service(&service, malformed).await).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (400, &"BAD_REQUEST".into())
        );
        let large = TestRequest::post()
            .uri("/anything")
            .insert_header((header::CONTENT_TYPE, "application/json"))
            .set_payload(format!("{{\"a\":\"{}\"}}", "x".repeat(200 * 1024)))
            .to_request();
        let (status, body) = json_of(call_service(&service, large).await).await;
        assert_eq!(status, 413);
        assert!(body["error"]["message"].is_string());
        // Another content type is left to the route: here the JSON 404.
        let text = TestRequest::post()
            .uri("/anything")
            .insert_header((header::CONTENT_TYPE, "text/plain"))
            .set_payload("{oops")
            .to_request();
        assert_eq!(call_service(&service, text).await.status(), 404);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn every_answer_carries_the_security_headers_and_a_request_id() {
    with_env(None, async {
        let service = init_service(app()).await;
        let response = call_service(
            &service,
            TestRequest::get()
                .uri("/health")
                .insert_header(("x-request-id", "abcdefgh-1234"))
                .to_request(),
        )
        .await;
        let headers = response.headers();
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("x-frame-options").unwrap(), "SAMEORIGIN");
        assert!(headers.get("strict-transport-security").is_some());
        assert!(headers.get("x-powered-by").is_none());
        assert_eq!(headers.get("x-request-id").unwrap(), "abcdefgh-1234");
    })
    .await;
}

#[test]
#[serial]
fn refuses_to_start_without_an_upstream_or_the_session_key() {
    let mut vars = support::env(Some("http://upstream.test"));
    temp_env::with_vars(vars.clone(), || {
        assert_eq!(startup::assert_startup_configuration(), Ok(()))
    });
    vars[0].1 = None;
    temp_env::with_vars(vars.clone(), || {
        assert_eq!(
            startup::assert_startup_configuration().unwrap_err(),
            "Missing configuration: JWT_PUBLIC_KEY"
        );
    });
    vars[0].1 = Some("not a key".to_owned());
    temp_env::with_vars(vars.clone(), || {
        assert!(startup::assert_startup_configuration()
            .unwrap_err()
            .contains("JWT_PUBLIC_KEY"));
    });
    temp_env::with_vars(support::env(None), || {
        assert!(startup::assert_startup_configuration()
            .unwrap_err()
            .contains("PROJECT_API"));
    });
    // MAIR-1267: the authentication API is required like the business upstreams.
    let without_auth: Vec<_> = support::env(Some("http://upstream.test"))
        .into_iter()
        .map(|(name, value)| {
            if name == "AUTH_API_URL" {
                (name, None)
            } else {
                (name, value)
            }
        })
        .collect();
    temp_env::with_vars(without_auth, || {
        assert!(startup::assert_startup_configuration()
            .unwrap_err()
            .contains("AUTH_API"));
    });
    temp_env::with_vars([("PORT", Some("4123"))], || {
        assert_eq!(startup::listen_port(), 4123)
    });
    temp_env::with_vars([("PORT", None::<&str>)], || {
        assert_eq!(startup::listen_port(), 4000)
    });
    temp_env::with_vars([("PORT", Some("nope"))], || {
        assert_eq!(startup::listen_port(), 4000)
    });
}
