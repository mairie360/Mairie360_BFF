//! MAIR-1462: a feature that is not enabled on the instance can neither be called nor show in the answers. The routes
//! below are test-only, mounted next to the real ones through the same mechanism as a gated route of the BFF
//! (`RequireFeature`, last wrap of the scope, and `FeatureFlags::strip_fields`).

mod support;

use actix_web::middleware::from_fn;
use actix_web::test::{call_service, init_service, TestRequest};
use actix_web::{web, HttpResponse};
use bff_mairie360::features::{FeatureFlags, RequireFeature};
use bff_mairie360::{app_with, routes, startup};
use mairie360_bffs_lib::session::require_session;
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, json_of, with_env, with_env_and_flags};

const FLAG: &str = "feature-probe";

/// The routes of the BFF plus a gated scope and a route whose answer carries a field of the feature.
fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/feature-probe")
            .wrap(from_fn(require_session))
            .wrap(RequireFeature::new(FLAG))
            .route(
                "",
                web::get().to(|| async { HttpResponse::Ok().json(json!({"ok": true})) }),
            )
            .route(
                "",
                web::post().to(|| async { HttpResponse::Created().json(json!({"ok": true})) }),
            ),
    )
    .route(
        "/feature-fields",
        web::get().to(|flags: FeatureFlags| async move {
            let mut body =
                json!({"id": 1, "probe": {"on": true}, "items": [{"id": 2, "probe": 1}]});
            flags.strip_fields(&mut body, FLAG, &["/probe", "/items/*/probe"]);
            HttpResponse::Ok().json(body)
        }),
    );
    routes::configure(cfg);
}

async fn call(flags: FeatureFlags, method: &str, path: &str, session: bool) -> (u16, Value) {
    let service = init_service(app_with(flags, configure)).await;
    let mut request = TestRequest::default()
        .method(actix_web::http::Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path);
    if session {
        request = request.insert_header(("authorization", bearer(1, "Admin")));
    }
    json_of(call_service(&service, request.to_request()).await).await
}

fn route_not_found() -> Value {
    json!({"error": {"code": "NOT_FOUND", "message": "Route not found", "details": []}})
}

fn disabled_states() -> [FeatureFlags; 3] {
    [
        FeatureFlags::none(),
        FeatureFlags::parse(""),
        FeatureFlags::parse("another-feature"),
    ]
}

#[actix_web::test]
#[serial]
async fn a_disabled_feature_answers_the_404_of_an_unknown_route() {
    with_env(None, async {
        for flags in disabled_states() {
            for method in ["GET", "POST"] {
                for session in [true, false] {
                    assert_eq!(
                        call(flags.clone(), method, "/feature-probe", session).await,
                        (404, route_not_found()),
                        "{method} with session {session}, flags {flags}"
                    );
                }
            }
            // A trailing slash does not get around it.
            assert_eq!(
                call(flags.clone(), "GET", "/feature-probe/", true).await,
                (404, route_not_found())
            );
        }
        // Indistinguishable from a route that does not exist.
        assert_eq!(
            call(FeatureFlags::none(), "GET", "/no-such-route", true).await,
            (404, route_not_found())
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn an_enabled_feature_is_served() {
    with_env(None, async {
        for flags in [FeatureFlags::parse(FLAG), FeatureFlags::all()] {
            assert_eq!(
                call(flags.clone(), "GET", "/feature-probe", true).await,
                (200, json!({"ok": true}))
            );
            assert_eq!(
                call(flags.clone(), "POST", "/feature-probe", true).await,
                (201, json!({"ok": true}))
            );
            // The session is still required once the feature is on.
            let (status, body) = call(flags, "GET", "/feature-probe", false).await;
            assert_eq!(status, 401);
            assert_eq!(body["error"]["code"], "UNAUTHORIZED");
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_fields_of_a_disabled_feature_leave_the_answer() {
    with_env(None, async {
        for flags in disabled_states() {
            assert_eq!(
                call(flags, "GET", "/feature-fields", false).await,
                (200, json!({"id": 1, "items": [{"id": 2}]}))
            );
        }
        for flags in [FeatureFlags::parse(FLAG), FeatureFlags::all()] {
            assert_eq!(
                call(flags, "GET", "/feature-fields", false).await,
                (
                    200,
                    json!({"id": 1, "probe": {"on": true}, "items": [{"id": 2, "probe": 1}]})
                )
            );
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn ungated_routes_answer_the_same_in_both_states() {
    with_env(None, async {
        for flags in [FeatureFlags::none(), FeatureFlags::all()] {
            assert_eq!(call(flags, "GET", "/health", false).await.0, 200, "/health");
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_flags_are_read_from_feature_flags_at_startup() {
    for (value, expected) in [
        (None, FeatureFlags::none()),
        (Some(""), FeatureFlags::none()),
        (Some("*"), FeatureFlags::all()),
        (
            Some("feature-probe, mair-1462, Bad"),
            FeatureFlags::parse(FLAG),
        ),
    ] {
        with_env_and_flags(None, value, async {
            assert_eq!(
                startup::feature_flags(),
                expected,
                "FEATURE_FLAGS={value:?}"
            );
        })
        .await;
    }
}
