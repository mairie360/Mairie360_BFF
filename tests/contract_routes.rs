//! Every operation of `contracts/openapi.json` is served: a request with a valid session never falls to the JSON 404
//! of unknown routes.

mod support;

use actix_web::http::Method;
use actix_web::test::{call_service, init_service, TestRequest};
use bff_mairie360::{app, openapi};
use serial_test::serial;
use support::{bearer, json_of, with_env};

/// The path with every `{param}` replaced by `1`.
fn concrete(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.starts_with('{') && segment.ends_with('}') {
                "1"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[actix_web::test]
#[serial]
async fn every_operation_of_the_contract_is_routed() {
    with_env(None, async {
        let service = init_service(app()).await;
        let paths = openapi::document()["paths"].as_object().unwrap();
        let mut missing = Vec::new();
        let mut operations = 0;
        for (path, item) in paths {
            for (method, _) in item.as_object().unwrap() {
                let Ok(method) = Method::from_bytes(method.to_ascii_uppercase().as_bytes()) else {
                    continue;
                };
                operations += 1;
                let request = TestRequest::default()
                    .method(method.clone())
                    .uri(&concrete(path))
                    .insert_header(("authorization", bearer(1, "admin")))
                    .to_request();
                let (status, body) = json_of(call_service(&service, request).await).await;
                let unrouted = status == 404 && body["error"]["message"] == "Route not found";
                if unrouted {
                    missing.push(format!("{method} {path}"));
                }
            }
        }
        assert_eq!(operations, 163, "operations of the contract");
        assert!(
            missing.is_empty(),
            "operations of the contract not routed: {missing:#?}"
        );
    })
    .await;
}
