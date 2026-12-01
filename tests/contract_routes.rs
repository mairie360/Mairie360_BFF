//! Every operation of `contracts/openapi.json` is served: a request with a valid session never falls to the JSON 404
//! of unknown routes. The modules not ported yet are listed below; the list shrinks with each pull request of the
//! port and is empty once the whole contract is served.

mod support;

use actix_web::http::Method;
use actix_web::test::{call_service, init_service, TestRequest};
use bff_mairie360::{app, openapi};
use serial_test::serial;
use support::{bearer, json_of, with_env};

/// Path prefixes of the modules not ported yet (a path is `prefix` or below `prefix/`).
const NOT_PORTED: &[&str] = &[
    "/search",
    "/me",
    "/session",
    "/user",
    "/admin",
    "/projects",
    "/projects-page",
    "/project-templates",
    "/project-groups",
    "/calendar",
    "/attachments",
    "/business-references",
    "/contacts",
    "/conversations",
    "/direct-messages",
    "/groups",
    "/link-suggestions",
    "/messaging",
    "/ws",
    "/elearning",
    "/dashboard",
    "/settings",
];

fn not_ported(path: &str) -> bool {
    NOT_PORTED
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}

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
        let mut unexpected = Vec::new();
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
                match (not_ported(path), unrouted) {
                    (false, true) => missing.push(format!("{method} {path}")),
                    (true, false) => unexpected.push(format!("{method} {path}")),
                    _ => {}
                }
            }
        }
        assert_eq!(operations, 161, "operations of the contract");
        assert!(
            missing.is_empty(),
            "operations of the contract not routed: {missing:#?}"
        );
        assert!(
            unexpected.is_empty(),
            "routed operations still listed in NOT_PORTED: {unexpected:#?}"
        );
    })
    .await;
}

#[test]
fn not_ported_lists_only_paths_of_the_contract() {
    let paths = openapi::document()["paths"].as_object().unwrap();
    for prefix in NOT_PORTED {
        assert!(
            paths
                .keys()
                .any(|path| path == prefix || path.starts_with(&format!("{prefix}/"))),
            "{prefix}"
        );
    }
}
