//! MAIR-1267: `POST /auth/refresh` and `POST /auth/logout` relay the authentication API's session protocol, so that
//! the single front renews and ends its session through its BFF instead of the Login front.

mod support;

use actix_web::http::header;
use actix_web::test::{call_service, init_service, read_body, TestRequest};
use bff_mairie360::app;
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, json_of, with_env};
use wiremock::matchers::{body_json, header as header_is, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const REFRESH: &str = "/api/v1/sessions/refresh";
const LOGOUT: &str = "/api/v1/auth/logout";

fn post(uri: &str, body: &Value) -> TestRequest {
    TestRequest::post()
        .uri(uri)
        .insert_header((header::CONTENT_TYPE, "application/json"))
        .set_payload(body.to_string())
}

fn single_call(requests: &[Request]) -> &Request {
    assert_eq!(requests.len(), 1, "one call to the authentication API");
    &requests[0]
}

#[actix_web::test]
#[serial]
async fn mair_1267_refresh_relays_the_rotated_session_of_the_authentication_api() {
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(REFRESH))
        .and(body_json(
            json!({ "refresh_token": "old-refresh", "device_info": "Firefox" }),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Authorization", "Bearer new-access")
                .set_body_json(
                    json!({ "refresh_token": "rotated-refresh", "internal": "never relayed" }),
                ),
        )
        .mount(&auth)
        .await;
    with_env(Some(&auth.uri()), async {
        let service = init_service(app()).await;
        let request = post(
            "/auth/refresh",
            &json!({ "refresh_token": "old-refresh", "device_info": "Firefox", "unknown": "dropped" }),
        )
        .insert_header((header::USER_AGENT, "Mozilla/5.0 test"))
        .insert_header(("X-Forwarded-For", "203.0.113.7"))
        .insert_header(("X-Real-IP", "203.0.113.7"))
        .insert_header((header::COOKIE, "accessToken=ignored; refreshToken=ignored"))
        .to_request();
        let response = call_service(&service, request).await;
        assert_eq!(response.headers().get(header::AUTHORIZATION).unwrap(), "Bearer new-access");
        assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert!(response.headers().get(header::SET_COOKIE).is_none(), "the BFF sets no cookie");
        let (status, body) = json_of(response).await;
        assert_eq!((status, &body), (200, &json!({ "refresh_token": "rotated-refresh" })));
        assert_contract("POST", "/auth/refresh", status, &body);
    })
    .await;
    let requests = auth.received_requests().await.unwrap();
    let sent = single_call(&requests);
    assert_eq!(sent.headers.get("user-agent").unwrap(), "Mozilla/5.0 test");
    assert_eq!(sent.headers.get("x-forwarded-for").unwrap(), "203.0.113.7");
    assert_eq!(sent.headers.get("x-real-ip").unwrap(), "203.0.113.7");
    assert!(
        sent.headers.get("cookie").is_none(),
        "no cookie leaves the BFF"
    );
    assert!(
        sent.headers.get("authorization").is_none(),
        "the refresh token is the only proof"
    );
}

#[actix_web::test]
#[serial]
async fn mair_1267_refresh_relays_the_refusals_the_front_acts_on() {
    for (upstream, expected) in [
        (400, 400),
        (401, 401),
        (409, 409),
        (429, 429),
        (500, 502),
        (503, 502),
    ] {
        let auth = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(REFRESH))
            .respond_with(
                ResponseTemplate::new(upstream)
                    .insert_header("Retry-After", "30")
                    .set_body_string("upstream detail never relayed"),
            )
            .mount(&auth)
            .await;
        with_env(Some(&auth.uri()), async {
            let service = init_service(app()).await;
            let response = call_service(
                &service,
                post("/auth/refresh", &json!({ "refresh_token": "r" })).to_request(),
            )
            .await;
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let (status, body) = json_of(response).await;
            assert_eq!(status, expected, "upstream {upstream}");
            assert!(body["error"]["message"].is_string(), "the error envelope");
            assert!(!body.to_string().contains("upstream detail"));
            if upstream == 429 {
                assert_eq!(retry_after.unwrap(), "30");
            }
            assert_contract("POST", "/auth/refresh", status, &body);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1267_refresh_refuses_an_incomplete_renewal() {
    for answer in [
        ResponseTemplate::new(200).set_body_json(json!({ "refresh_token": "rotated" })),
        ResponseTemplate::new(200)
            .insert_header("Authorization", "Basic abc")
            .set_body_json(json!({ "refresh_token": "rotated" })),
        ResponseTemplate::new(200)
            .insert_header("Authorization", "Bearer new-access")
            .set_body_json(json!({ "refresh_token": "" })),
        ResponseTemplate::new(200)
            .insert_header("Authorization", "Bearer new-access")
            .set_body_string("not json"),
    ] {
        let auth = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(REFRESH))
            .respond_with(answer)
            .mount(&auth)
            .await;
        with_env(Some(&auth.uri()), async {
            let service = init_service(app()).await;
            let response = call_service(
                &service,
                post("/auth/refresh", &json!({ "refresh_token": "r" })).to_request(),
            )
            .await;
            assert!(response.headers().get(header::AUTHORIZATION).is_none());
            let (status, body) = json_of(response).await;
            assert_eq!(
                (status, &body["error"]["message"]),
                (502, &json!("The AUTH_API answer is invalid."))
            );
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1267_session_routes_validate_the_body_before_any_call() {
    let auth = MockServer::start().await;
    with_env(Some(&auth.uri()), async {
        let service = init_service(app()).await;
        let long = "x".repeat(513);
        for uri in ["/auth/refresh", "/auth/logout"] {
            for body in [
                json!({}),
                json!({ "refresh_token": "" }),
                json!({ "refresh_token": 12 }),
                json!({ "refresh_token": long }),
            ] {
                let (status, answer) =
                    json_of(call_service(&service, post(uri, &body).to_request()).await).await;
                assert_eq!(status, 400, "{uri} {body}");
                assert_eq!(answer["error"]["message"], "Validation failed");
                assert_eq!(answer["error"]["details"][0]["path"], "body.refresh_token");
                assert_contract("POST", uri, status, &answer);
            }
        }
    })
    .await;
    assert!(auth.received_requests().await.unwrap().is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1267_logout_ends_the_session_of_the_refresh_token() {
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGOUT))
        .and(body_json(json!({ "refresh_token": "the-refresh" })))
        .and(header_is("user-agent", "Mozilla/5.0 test"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&auth)
        .await;
    with_env(Some(&auth.uri()), async {
        let service = init_service(app()).await;
        let request = post(
            "/auth/logout",
            &json!({ "refresh_token": "the-refresh", "other": 1 }),
        )
        .insert_header((header::USER_AGENT, "Mozilla/5.0 test"))
        .to_request();
        let response = call_service(&service, request).await;
        assert_eq!(response.status(), 204);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert!(read_body(response).await.is_empty());
    })
    .await;
    let requests = auth.received_requests().await.unwrap();
    assert!(single_call(&requests)
        .headers
        .get("authorization")
        .is_none());
}

#[actix_web::test]
#[serial]
async fn mair_1267_logout_relays_its_refusals_and_asks_for_a_retry_when_unpublished() {
    for (upstream, expected) in [(400, 400), (429, 429), (500, 502), (503, 502)] {
        let auth = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(LOGOUT))
            .respond_with(ResponseTemplate::new(upstream).insert_header("Retry-After", "5"))
            .mount(&auth)
            .await;
        with_env(Some(&auth.uri()), async {
            let service = init_service(app()).await;
            let (status, body) = json_of(
                call_service(
                    &service,
                    post("/auth/logout", &json!({ "refresh_token": "r" })).to_request(),
                )
                .await,
            )
            .await;
            assert_eq!(status, expected, "upstream {upstream}");
            assert_contract("POST", "/auth/logout", status, &body);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1267_session_routes_answer_503_without_the_authentication_api() {
    with_env(None, async {
        let service = init_service(app()).await;
        for uri in ["/auth/refresh", "/auth/logout"] {
            let (status, body) = json_of(
                call_service(
                    &service,
                    post(uri, &json!({ "refresh_token": "r" })).to_request(),
                )
                .await,
            )
            .await;
            assert_eq!(status, 503, "{uri}");
            assert_contract("POST", uri, status, &body);
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1267_the_other_sign_in_routes_stay_on_the_authentication_api() {
    with_env(None, async {
        let service = init_service(app()).await;
        for uri in [
            "/auth/login",
            "/auth/login/2fa",
            "/auth/forgot-password",
            "/auth/passkey",
        ] {
            let (status, body) =
                json_of(call_service(&service, post(uri, &json!({})).to_request()).await).await;
            assert_eq!(
                (status, &body["error"]["message"]),
                (404, &json!("Route not found")),
                "{uri}"
            );
        }
        let (status, _) = json_of(
            call_service(
                &service,
                TestRequest::get().uri("/auth/refresh").to_request(),
            )
            .await,
        )
        .await;
        assert_eq!(status, 404, "POST only");
    })
    .await;
}

const EXCHANGE: &str = "/api/v1/auth/session/exchange";

#[actix_web::test]
#[serial]
async fn mair_1287_exchange_relays_the_handed_over_session_of_the_authentication_api() {
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(EXCHANGE))
        .and(body_json(json!({ "code": "one-time-code" })))
        .and(header_is("x-forwarded-for", "203.0.113.7"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Authorization", "Bearer handed-access")
                .set_body_json(
                    json!({ "refresh_token": "handed-refresh", "internal": "never relayed" }),
                ),
        )
        .mount(&auth)
        .await;
    with_env(Some(&auth.uri()), async {
        let service = init_service(app()).await;
        let request = post(
            "/auth/exchange",
            &json!({ "code": "one-time-code", "unknown": "dropped" }),
        )
        .insert_header((header::USER_AGENT, "Mozilla/5.0 test"))
        .insert_header(("X-Forwarded-For", "203.0.113.7"))
        .to_request();
        let response = call_service(&service, request).await;
        assert_eq!(
            response.headers().get(header::AUTHORIZATION).unwrap(),
            "Bearer handed-access"
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert!(
            response.headers().get(header::SET_COOKIE).is_none(),
            "the BFF sets no cookie"
        );
        let (status, body) = json_of(response).await;
        assert_eq!(
            (status, &body),
            (200, &json!({ "refresh_token": "handed-refresh" }))
        );
        assert_contract("POST", "/auth/exchange", status, &body);
    })
    .await;
    let requests = auth.received_requests().await.unwrap();
    let sent = single_call(&requests);
    assert_eq!(sent.headers.get("user-agent").unwrap(), "Mozilla/5.0 test");
    assert!(
        sent.headers.get("authorization").is_none(),
        "the code is the only proof"
    );
}

#[actix_web::test]
#[serial]
async fn mair_1287_exchange_relays_a_spent_code_and_the_limit_and_refuses_an_incomplete_session() {
    for (answer, expected) in [
        (
            ResponseTemplate::new(400).set_body_string("upstream detail"),
            400,
        ),
        (
            ResponseTemplate::new(401).set_body_string("upstream detail"),
            401,
        ),
        (
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "30")
                .set_body_string("upstream detail"),
            429,
        ),
        (
            ResponseTemplate::new(503).set_body_string("upstream detail"),
            502,
        ),
        (
            ResponseTemplate::new(200).set_body_json(json!({ "refresh_token": "no-jwt" })),
            502,
        ),
        (
            ResponseTemplate::new(200)
                .insert_header("Authorization", "Bearer a")
                .set_body_json(json!({})),
            502,
        ),
    ] {
        let auth = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(EXCHANGE))
            .respond_with(answer)
            .mount(&auth)
            .await;
        with_env(Some(&auth.uri()), async {
            let service = init_service(app()).await;
            let response = call_service(
                &service,
                post("/auth/exchange", &json!({ "code": "c" })).to_request(),
            )
            .await;
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let (status, body) = json_of(response).await;
            assert_eq!(status, expected);
            assert!(!body.to_string().contains("upstream detail"));
            if expected == 429 {
                assert_eq!(retry_after.unwrap(), "30");
            }
            assert_contract("POST", "/auth/exchange", status, &body);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1287_exchange_validates_the_code_before_any_call() {
    let auth = MockServer::start().await;
    with_env(Some(&auth.uri()), async {
        let service = init_service(app()).await;
        for body in [
            json!({}),
            json!({ "code": "" }),
            json!({ "code": 42 }),
            json!({ "code": "a".repeat(513) }),
        ] {
            let (status, answer) =
                json_of(call_service(&service, post("/auth/exchange", &body).to_request()).await)
                    .await;
            assert_eq!(status, 400, "{body}");
            assert_contract("POST", "/auth/exchange", status, &answer);
        }
    })
    .await;
    assert!(auth.received_requests().await.unwrap().is_empty());
}
