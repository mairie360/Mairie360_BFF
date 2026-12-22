//! E-learning module (`/elearning/*`): the whole app against one wiremock server standing in for Core API (profile and
//! roles) and E-learning API (courses, progress, administration). Every BFF answer with a JSON body is checked against
//! `contracts/openapi.json`; the PDF answers are checked byte for byte.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use actix_web::http::header;
use actix_web::test::{call_service, init_service, read_body, TestRequest};
use bff_mairie360::app;
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, bearer, json_of, sign, signing_key, with_env};
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const ME: &str = "/api/v1/user/me/";
const CATALOG: &str = "/api/v1/formations/catalog/";
const PDF: &str = "%PDF-1.4\n1 0 obj << >> endobj\n%%EOF\n";

/// What a test request got back.
struct Answer {
    status: u16,
    headers: header::HeaderMap,
    body: Value,
    bytes: Vec<u8>,
}

/// Sends `request` to the whole app, every upstream at `upstream`.
async fn send(upstream: &MockServer, request: TestRequest) -> Answer {
    with_env(Some(&upstream.uri()), async {
        let service = init_service(app()).await;
        let response = call_service(&service, request.to_request()).await;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = read_body(response).await.to_vec();
        Answer {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            bytes,
        }
    })
    .await
}

/// `request` with the session of `sub` and `role` (`""`: a token without role, the role is read from Core).
fn as_user(request: TestRequest, sub: i64, role: &str) -> TestRequest {
    request.insert_header((header::AUTHORIZATION, bearer(sub, role)))
}

fn agent(request: TestRequest) -> TestRequest {
    as_user(request, 2, "")
}

fn admin(request: TestRequest) -> TestRequest {
    as_user(request, 1, "Admin")
}

/// A token signed like Core with the given claims besides `sub`, `exp`, `iss` and `aud`.
fn bearer_with(sub: i64, extra: &Value) -> String {
    use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
    let key = signing_key();
    let mut claims = json!({"sub": sub.to_string(), "exp": 4_102_444_800_u64, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE});
    for (name, value) in extra.as_object().unwrap() {
        claims[name] = value.clone();
    }
    let token = sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        &claims,
    );
    format!("Bearer {token}")
}

fn core_me(fields: Value) -> Value {
    let mut me = json!({
        "first_name": "Alice", "last_name": "Martin", "email": "alice.martin@mairie.test", "phone": "+33123456789",
        "status": "active", "role": "User", "roles": ["User"],
        "groups": [{"id": 1, "name": "Service urbanisme", "owner_id": 1, "description": null},
                   {"id": 2, "name": "Direction générale", "owner_id": 1, "description": null}],
        "modules": ["dashboard", "training"], "has_photo": false,
    });
    for (name, value) in fields.as_object().unwrap() {
        me[name] = value.clone();
    }
    me
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// An upstream error: a text body, never relayed.
fn refused(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_string(format!("upstream detail {status}"))
}

async fn on(server: &MockServer, verb: &str, route: &str, reply: ResponseTemplate) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(reply)
        .mount(server)
        .await;
}

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap_or_default()
}

async fn calls(server: &MockServer, verb: &str, route: &str) -> Vec<Request> {
    requests(server)
        .await
        .into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == route)
        .collect()
}

fn catalog_file(id: i64, name: &str, kind: &str, fields: Value) -> Value {
    let file_type = match kind {
        "video" => "Video",
        "pdf" => "Pdf",
        _ => "Error",
    };
    let mut file = json!({"id": id, "file_name": name, "file_type": file_type, "file_size_bytes": 1024, "kind": kind,
        "title": name, "description": null, "duration_seconds": null, "is_required": true, "sort_order": 1, "url": null});
    for (key, value) in fields.as_object().unwrap() {
        file[key] = value.clone();
    }
    file
}

fn catalog_module(id: i64, name: &str, completed: bool, fields: Value, files: Vec<Value>) -> Value {
    let mut module = json!({"id": id, "name": name, "description": format!("{name} description"), "completed": completed,
        "duration_seconds": 0, "sort_order": null, "files": files});
    for (key, value) in fields.as_object().unwrap() {
        module[key] = value.clone();
    }
    module
}

fn catalog_formation(
    id: i64,
    name: &str,
    status: &str,
    fields: Value,
    modules: Vec<Value>,
) -> Value {
    let mut formation = json!({"id": id, "name": name, "description": format!("{name} description"), "status": status,
        "category": null, "deadline": null, "instructor": null, "is_mandatory": false, "learners": 1, "level": null,
        "rating_average": null, "rating_count": 0, "my_rating": null, "source": "internal", "started_at": null,
        "completed_at": null, "last_activity_at": null, "last_reminder_at": null, "modules": modules});
    for (key, value) in fields.as_object().unwrap() {
        formation[key] = value.clone();
    }
    formation
}

/// The catalogue of the learner tests: course 4 (chapter 11 completed, chapter 12 not) and course 9.
fn enrolments(chapter_12_completed: bool) -> Value {
    json!({"formations": [
        catalog_formation(4, "RGPD pour les agents", "InProgress", json!({}), vec![
            catalog_module(11, "Les principes", true, json!({}), vec![
                catalog_file(27, "principes.pdf", "pdf", json!({})),
                catalog_file(28, "intro.mp4", "video", json!({"sort_order": 2})),
            ]),
            catalog_module(12, "Les obligations", chapter_12_completed, json!({}), vec![catalog_file(29, "registre.pdf", "pdf", json!({}))]),
        ]),
        catalog_formation(9, "Accueil du public", "NotStarted", json!({}), vec![catalog_module(31, "Posture", false, json!({}), vec![])]),
    ]})
}

async fn learner_upstream() -> MockServer {
    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({})))).await;
    on(&server, "GET", CATALOG, ok(enrolments(false))).await;
    server
}

fn error_body(code: &str, message: &str) -> Value {
    json!({"error": {"code": code, "message": message, "details": []}})
}

// --- The caller's profile, from Core ---

#[actix_web::test]
#[serial]
async fn the_profile_is_the_core_profile_of_the_verified_caller() {
    let server = learner_upstream().await;
    let answer = send(
        &server,
        as_user(TestRequest::get().uri("/elearning/profile"), 99, ""),
    )
    .await;

    assert_eq!(answer.status, 200);
    assert_contract("GET", "/elearning/profile", 200, &answer.body);
    assert_eq!(
        answer.body["user"],
        json!({"id": "99", "name": "Alice Martin", "initials": "AM", "email": "alice.martin@mairie.test",
            "phone": "+33123456789", "service": "Service urbanisme, Direction générale", "role": "User", "isAdmin": false})
    );
    assert_eq!(answer.body["footer"]["productName"], "Mairie360");
    assert_eq!(
        answer.headers.get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let me = calls(&server, "GET", ME).await;
    assert_eq!(me.len(), 1);
    assert_eq!(
        me[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        bearer(99, "")
    );
    assert_eq!(me[0].headers.get("accept").unwrap(), "application/json");
}

#[actix_web::test]
#[serial]
async fn a_user_without_role_is_a_guest_and_an_admin_role_anywhere_makes_an_administrator() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        ME,
        ok(core_me(
            json!({"phone": null, "role": "", "roles": [], "groups": []}),
        )),
    )
    .await;
    let guest = send(&server, agent(TestRequest::get().uri("/elearning/profile"))).await;
    assert_contract("GET", "/elearning/profile", 200, &guest.body);
    assert_eq!(
        guest.body["user"],
        json!({"id": "2", "name": "Alice Martin", "initials": "AM", "email": "alice.martin@mairie.test", "role": "Guest", "isAdmin": false})
    );

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        ME,
        ok(core_me(
            json!({"roles": ["User", "Admin"], "is_admin": true}),
        )),
    )
    .await;
    let admin = send(&server, agent(TestRequest::get().uri("/elearning/profile"))).await;
    assert_eq!(
        (&admin.body["user"]["role"], &admin.body["user"]["isAdmin"]),
        (&json!("User"), &json!(true))
    );
}

#[actix_web::test]
#[serial]
async fn every_route_answers_401_without_a_session_before_any_upstream_call() {
    let server = MockServer::start().await;
    for (verb, uri, template) in [
        ("GET", "/elearning/catalog", "/elearning/catalog"),
        ("GET", "/elearning/profile", "/elearning/profile"),
        (
            "POST",
            "/elearning/courses/4/start",
            "/elearning/courses/{courseId}/start",
        ),
        (
            "POST",
            "/elearning/courses/4/contents/27/complete",
            "/elearning/courses/{courseId}/contents/{contentId}/complete",
        ),
        (
            "POST",
            "/elearning/courses/4/rating",
            "/elearning/courses/{courseId}/rating",
        ),
        (
            "GET",
            "/elearning/training-time",
            "/elearning/training-time",
        ),
        ("GET", "/elearning/certificates", "/elearning/certificates"),
        (
            "POST",
            "/elearning/admin/courses",
            "/elearning/admin/courses",
        ),
        (
            "DELETE",
            "/elearning/admin/courses/4",
            "/elearning/admin/courses/{courseId}",
        ),
        (
            "POST",
            "/elearning/admin/uploads",
            "/elearning/admin/uploads",
        ),
        ("GET", "/elearning/admin/agents", "/elearning/admin/agents"),
        ("GET", "/elearning/admin/stats", "/elearning/admin/stats"),
    ] {
        for authorization in [None, Some("Basic YWxpY2U6c2VjcmV0"), Some("Bearer ")] {
            let mut request = TestRequest::default()
                .method(verb.parse().unwrap())
                .uri(uri)
                .insert_header((
                    header::COOKIE,
                    format!("accessToken={}", support::token(2, "")),
                ));
            if let Some(value) = authorization {
                request = request.insert_header((header::AUTHORIZATION, value));
            }
            let answer = send(&server, request).await;
            assert_eq!(answer.status, 401, "{verb} {uri}");
            assert_contract(verb, template, 401, &answer.body);
            assert_eq!(answer.body, error_body("UNAUTHORIZED", "Invalid session."));
            assert_eq!(
                answer.headers.get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
        }
    }
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn core_failures_of_the_profile_read_are_mapped() {
    for (reply, status, message) in [
        (refused(401), 401, "Invalid session."),
        (refused(403), 401, "Invalid session."),
        (
            ResponseTemplate::new(500).set_body_string("panic in handler"),
            502,
            "Upstream service error",
        ),
        (refused(404), 502, "Upstream service error"),
        (refused(422), 502, "Upstream service error"),
        (
            ResponseTemplate::new(200).set_body_string("OK"),
            502,
            "The CORE_API answer is invalid.",
        ),
        (
            ok(json!({"groups": [], "roles": []})),
            502,
            "The CORE_API answer is invalid.",
        ),
    ] {
        let server = MockServer::start().await;
        on(&server, "GET", ME, reply).await;
        let answer = send(&server, agent(TestRequest::get().uri("/elearning/profile"))).await;
        let code = if status == 401 {
            "UNAUTHORIZED"
        } else {
            "BAD_GATEWAY"
        };
        assert_eq!(
            (answer.status, &answer.body),
            (status, &error_body(code, message))
        );
        assert_contract("GET", "/elearning/profile", status, &answer.body);
    }
}

#[actix_web::test]
#[serial]
async fn mair_562_a_persistent_core_429_is_answered_429_with_retry_after() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        ME,
        refused(429).insert_header("Retry-After", "30"),
    )
    .await;
    let answer = send(&server, agent(TestRequest::get().uri("/elearning/profile"))).await;
    assert_eq!(answer.status, 429);
    assert_eq!(answer.headers.get(header::RETRY_AFTER).unwrap(), "30");
    assert_eq!(answer.body["error"]["code"], "TOO_MANY_REQUESTS");
    assert_contract("GET", "/elearning/profile", 429, &answer.body);
}

/// The first answer is `first`, every other one `then`.
struct FirstThen(ResponseTemplate, ResponseTemplate, Arc<AtomicUsize>);

impl Respond for FirstThen {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.2.fetch_add(1, Ordering::SeqCst) == 0 {
            self.0.clone()
        } else {
            self.1.clone()
        }
    }
}

#[actix_web::test]
#[serial]
async fn the_core_read_and_the_catalogue_are_retried_once_on_a_transient_failure() {
    let server = MockServer::start().await;
    let first = |ok_body: Value| FirstThen(refused(503), ok(ok_body), Arc::default());
    Mock::given(method("GET"))
        .and(path(ME))
        .respond_with(first(core_me(json!({}))))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(CATALOG))
        .respond_with(first(enrolments(false)))
        .mount(&server)
        .await;

    let answer = send(&server, agent(TestRequest::get().uri("/elearning/catalog"))).await;
    assert_eq!(answer.status, 200);
    assert_eq!(calls(&server, "GET", ME).await.len(), 2);
    assert_eq!(calls(&server, "GET", CATALOG).await.len(), 2);
}

#[actix_web::test]
#[serial]
async fn an_unconfigured_or_unreachable_upstream_is_503_or_502() {
    let answer = with_env(None, async {
        let service = init_service(app()).await;
        json_of(
            call_service(
                &service,
                agent(TestRequest::get().uri("/elearning/profile")).to_request(),
            )
            .await,
        )
        .await
    })
    .await;
    assert_eq!(
        answer,
        (
            503,
            error_body(
                "SERVICE_UNAVAILABLE",
                "The CORE_API service is not configured."
            )
        )
    );

    let without_session = with_env(None, async {
        let service = init_service(app()).await;
        call_service(
            &service,
            TestRequest::get().uri("/elearning/profile").to_request(),
        )
        .await
        .status()
    })
    .await;
    assert_eq!(without_session, 401);

    let unreachable = with_env(Some("http://127.0.0.1:1"), async {
        let service = init_service(app()).await;
        json_of(
            call_service(
                &service,
                agent(TestRequest::get().uri("/elearning/profile")).to_request(),
            )
            .await,
        )
        .await
    })
    .await;
    assert_eq!(
        unreachable,
        (
            502,
            error_body("BAD_GATEWAY", "The CORE_API service is unavailable.")
        )
    );
}

#[actix_web::test]
#[serial]
async fn mair_684_patch_profile_is_not_served_and_never_reaches_core() {
    let server = learner_upstream().await;
    let answer = send(
        &server,
        agent(TestRequest::patch().uri("/elearning/profile"))
            .set_json(json!({"email": "new@mairie.test"})),
    )
    .await;
    assert_eq!(
        (answer.status, answer.body),
        (404, error_body("NOT_FOUND", "Route not found"))
    );
    assert!(requests(&server).await.is_empty());
}

// --- Catalogue and progress ---

#[actix_web::test]
#[serial]
async fn the_catalogue_shapes_the_enrolments_in_one_call() {
    let server = learner_upstream().await;
    let answer = send(&server, agent(TestRequest::get().uri("/elearning/catalog"))).await;

    assert_eq!(answer.status, 200);
    assert_contract("GET", "/elearning/catalog", 200, &answer.body);
    let body = &answer.body;
    assert_eq!(body["user"]["id"], "2");
    assert_eq!(body["notifications"], json!({"unreadCount": 0}));
    assert_eq!(body["catalog"]["certificationCount"], 0);
    assert_eq!(
        body["catalog"]["categories"],
        json!([{"label": "Toutes les categories", "value": "all"}])
    );
    assert_eq!(
        body["catalog"]["stats"],
        json!([{"label": "Formations disponibles", "value": 2}, {"label": "En cours", "value": 1}, {"label": "Terminees", "value": 0}])
    );
    assert_eq!(
        body["catalog"]["courses"][0],
        json!({
            "id": "4", "title": "RGPD pour les agents", "description": "RGPD pour les agents description", "ratingCount": 0,
            "chapters": 2, "learners": 1, "mandatory": false, "source": "internal", "statusValue": "in-progress",
            "statusBadge": {"label": "En cours", "variant": "inProgress"}, "progress": 50,
            "details": {
                "title": "RGPD pour les agents", "description": "RGPD pour les agents description", "progress": 50,
                "completed": false, "completionRating": {"submitted": false, "max": 5},
                "chapters": [
                    {"id": "11", "title": "Les principes", "description": "Les principes description", "completed": true, "active": false,
                     "contents": [
                        {"id": "27", "title": "principes.pdf", "type": "pdf", "fileName": "principes.pdf", "completed": true, "required": true},
                        {"id": "28", "title": "intro.mp4", "type": "video", "fileName": "intro.mp4", "completed": true, "required": true},
                     ]},
                    {"id": "12", "title": "Les obligations", "description": "Les obligations description", "completed": false, "active": true,
                     "contents": [{"id": "29", "title": "registre.pdf", "type": "pdf", "fileName": "registre.pdf", "completed": false, "required": true}]},
                ],
            },
        })
    );
    assert_eq!(body["catalog"]["courses"][1]["statusValue"], "not-started");
    let catalog = calls(&server, "GET", CATALOG).await;
    assert_eq!(catalog.len(), 1);
    assert_eq!(
        catalog[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        bearer(2, "")
    );
}

#[actix_web::test]
#[serial]
async fn mair_1150_the_catalogue_maps_the_v2_fields_in_display_order() {
    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({})))).await;
    let formation = catalog_formation(
        4,
        "RGPD pour les agents",
        "Completed",
        json!({
        "category": "Juridique", "level": "intermediate", "is_mandatory": true, "deadline": "2026-06-30",
        "instructor": "DPO de la mairie", "learners": 40, "rating_average": 4.25, "rating_count": 12, "my_rating": 4,
        "source": "platform", "started_at": "2026-03-02T08:15:00Z", "completed_at": "2026-03-20T16:40:00Z",
        "last_activity_at": "2026-03-20T16:40:00Z", "last_reminder_at": "2026-03-10T09:00:00Z"}),
        vec![
            catalog_module(
                12,
                "Les obligations",
                true,
                json!({"sort_order": 2, "duration_seconds": 4500}),
                vec![
                    catalog_file(
                        31,
                        "quiz",
                        "quiz",
                        json!({"title": "Quiz final", "sort_order": 3, "is_required": false, "duration_seconds": 900}),
                    ),
                    catalog_file(
                        30,
                        "cnil",
                        "link",
                        json!({"title": "Le site de la CNIL", "url": "https://www.cnil.fr/", "sort_order": 1, "duration_seconds": 600}),
                    ),
                    catalog_file(
                        32,
                        "podcast.mp3",
                        "audio",
                        json!({"title": "Podcast", "description": "Entretien", "sort_order": 2, "duration_seconds": 3000}),
                    ),
                ],
            ),
            catalog_module(
                11,
                "Les principes",
                true,
                json!({"sort_order": 1, "duration_seconds": 3600}),
                vec![catalog_file(
                    27,
                    "guide.docx",
                    "document",
                    json!({"title": "Guide", "duration_seconds": 3600}),
                )],
            ),
        ],
    );
    on(
        &server,
        "GET",
        CATALOG,
        ok(json!({"formations": [formation]})),
    )
    .await;

    let answer = send(&server, agent(TestRequest::get().uri("/elearning/catalog"))).await;
    assert_eq!(answer.status, 200);
    assert_contract("GET", "/elearning/catalog", 200, &answer.body);
    let course = &answer.body["catalog"]["courses"][0];
    for (key, value) in [
        ("category", json!("Juridique")),
        (
            "levelBadge",
            json!({"label": "Intermédiaire", "variant": "intermediate"}),
        ),
        (
            "titleBadge",
            json!({"label": "Obligatoire", "variant": "mandatory"}),
        ),
        ("rating", json!(4.25)),
        ("duration", json!("2 h 15")),
        ("durationSeconds", json!(8100)),
        ("statusValue", json!("completed")),
        ("progress", json!(100)),
        ("lastReminderAt", json!("2026-03-10T09:00:00Z")),
    ] {
        assert_eq!(course[key], value, "{key}");
    }
    assert_eq!(course["details"]["ratingLabel"], "4,3 (12 avis)");
    assert_eq!(
        course["details"]["completionRating"],
        json!({"submitted": true, "initialValue": 4, "max": 5})
    );
    let chapters = course["details"]["chapters"].as_array().unwrap();
    assert_eq!(
        (&chapters[0]["id"], &chapters[0]["duration"]),
        (&json!("11"), &json!("1 h"))
    );
    assert_eq!(
        (&chapters[1]["id"], &chapters[1]["duration"]),
        (&json!("12"), &json!("1 h 15"))
    );
    assert_eq!(
        chapters[1]["contents"],
        json!([
            {"id": "30", "title": "Le site de la CNIL", "type": "link", "duration": "10 min", "durationSeconds": 600, "href": "https://www.cnil.fr/", "completed": true, "required": true},
            {"id": "32", "title": "Podcast", "type": "audio", "description": "Entretien", "duration": "50 min", "durationSeconds": 3000, "fileName": "podcast.mp3", "completed": true, "required": true},
            {"id": "31", "title": "Quiz final", "type": "quiz", "duration": "15 min", "durationSeconds": 900, "completed": true, "required": false},
        ])
    );
    assert_eq!(
        answer.body["catalog"]["categories"],
        json!([{"label": "Toutes les categories", "value": "all"}, {"label": "Juridique", "value": "Juridique"}])
    );
}

#[actix_web::test]
#[serial]
async fn the_catalogue_filters_pages_and_validates_its_query() {
    let server = learner_upstream().await;
    let answer = send(
        &server,
        agent(
            TestRequest::get()
                .uri("/elearning/catalog?status=not-started&search=ACCUEIL&pageSize=10"),
        ),
    )
    .await;
    assert_eq!(answer.status, 200);
    let ids: Vec<&Value> = answer.body["catalog"]["courses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|course| &course["id"])
        .collect();
    assert_eq!(ids, [&json!("9")]);
    let page = send(
        &server,
        agent(TestRequest::get().uri("/elearning/catalog?page=2&pageSize=1")),
    )
    .await;
    assert_eq!(page.body["catalog"]["courses"][0]["id"], "9");

    let server = MockServer::start().await;
    let invalid = send(
        &server,
        agent(TestRequest::get().uri("/elearning/catalog?status=done")),
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert_contract("GET", "/elearning/catalog", 400, &invalid.body);
    assert_eq!(invalid.body["error"]["details"][0]["path"], "query.status");
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn the_catalogue_answers_502_to_a_formation_without_modules_and_relays_a_401() {
    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({})))).await;
    on(
        &server,
        "GET",
        CATALOG,
        ok(json!({"formations": [{"id": 4, "name": "RGPD"}]})),
    )
    .await;
    let answer = send(&server, agent(TestRequest::get().uri("/elearning/catalog"))).await;
    assert_eq!(
        (answer.status, &answer.body),
        (
            502,
            &error_body("BAD_GATEWAY", "The ELEARNING_API answer is invalid.")
        )
    );
    assert_contract("GET", "/elearning/catalog", 502, &answer.body);

    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({})))).await;
    on(&server, "GET", CATALOG, refused(401)).await;
    let answer = send(&server, agent(TestRequest::get().uri("/elearning/catalog"))).await;
    assert_eq!(answer.status, 401);
    assert_contract("GET", "/elearning/catalog", 401, &answer.body);
}

#[actix_web::test]
#[serial]
async fn completing_a_content_completes_its_chapter_and_reads_the_progress_again() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(CATALOG))
        .respond_with(FirstThen(
            ok(enrolments(true)),
            ok(enrolments(true)),
            Arc::default(),
        ))
        .mount(&server)
        .await;
    on(&server, "GET", "/api/v1/formations/4/12/", ok(json!({"files": [{"id": 29, "file_name": "registre.pdf", "file_type": "Pdf", "file_size_bytes": 1}]}))).await;
    Mock::given(method("PATCH"))
        .and(path("/api/v1/formations/4/12/"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/29/complete"))
            .set_json(json!({"chapterId": "12", "completed": true})),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/contents/{contentId}/complete",
        200,
        &answer.body,
    );
    for (key, value) in [
        ("progress", json!(100)),
        ("completed", json!(true)),
        ("completedChapters", json!(2)),
        ("totalChapters", json!(2)),
        ("completedRequiredContents", json!(3)),
        ("totalRequiredContents", json!(3)),
    ] {
        assert_eq!(answer.body[key], value, "{key}");
    }
    assert_eq!(
        (&answer.body["chapter"]["id"], &answer.body["content"]["id"]),
        (&json!("12"), &json!("29"))
    );
    assert!(
        calls(&server, "GET", ME).await.is_empty(),
        "no profile read"
    );
}

#[actix_web::test]
#[serial]
async fn mair_1323_unticking_a_content_uncompletes_its_chapter_and_reads_the_progress_again() {
    let server = MockServer::start().await;
    on(&server, "GET", CATALOG, ok(enrolments(false))).await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/11/",
        ok(json!({"files": [{"id": 27}, {"id": 28}]})),
    )
    .await;
    Mock::given(method("PATCH"))
        .and(path("/api/v1/formations/4/11/"))
        .and(body_json(json!({"completed": false})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/27/complete"))
            .set_json(json!({"chapterId": "11", "completed": false})),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/contents/{contentId}/complete",
        200,
        &answer.body,
    );
    assert_eq!(
        (&answer.body["chapter"]["id"], &answer.body["content"]["id"]),
        (&json!("11"), &json!("27"))
    );
    // The completion side is unchanged: `completed: true` still sends `{ "completed": true }`.
    let server = MockServer::start().await;
    on(&server, "GET", CATALOG, ok(enrolments(true))).await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/12/",
        ok(json!({"files": [{"id": 29}]})),
    )
    .await;
    Mock::given(method("PATCH"))
        .and(path("/api/v1/formations/4/12/"))
        .and(body_json(json!({"completed": true})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/29/complete"))
            .set_json(json!({"chapterId": "12", "completed": true})),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
}

#[actix_web::test]
#[serial]
async fn mair_1323_unticking_a_content_keeps_the_404_of_a_course_the_caller_is_not_enrolled_in() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/11/",
        ok(json!({"files": [{"id": 27}]})),
    )
    .await;
    on(&server, "PATCH", "/api/v1/formations/4/11/", refused(403)).await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/27/complete"))
            .set_json(json!({"chapterId": "11", "completed": false})),
    )
    .await;
    assert_eq!(
        (answer.status, &answer.body["error"]["message"]),
        (404, &json!("Course not found."))
    );
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/contents/{contentId}/complete",
        404,
        &answer.body,
    );
}

#[actix_web::test]
#[serial]
async fn completing_a_content_answers_404_and_400_without_writing() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/12/",
        ok(json!({"files": [{"id": 29}]})),
    )
    .await;
    on(&server, "GET", "/api/v1/formations/4/31/", refused(404)).await;
    on(&server, "GET", "/api/v1/formations/77/12/", refused(403)).await;
    for (uri, chapter, message, at) in [
        (
            "/elearning/courses/4/contents/27/complete",
            "12",
            "Content not found.",
            "params.contentId",
        ),
        (
            "/elearning/courses/4/contents/29/complete",
            "31",
            "Chapter not found.",
            "body.chapterId",
        ),
        (
            "/elearning/courses/77/contents/29/complete",
            "12",
            "Course not found.",
            "params.courseId",
        ),
    ] {
        let answer = send(
            &server,
            agent(TestRequest::post().uri(uri))
                .set_json(json!({"chapterId": chapter, "completed": true})),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (404, &json!(message)),
            "{uri}"
        );
        assert_eq!(answer.body["error"]["details"][0]["path"], at);
        assert_contract(
            "POST",
            "/elearning/courses/{courseId}/contents/{contentId}/complete",
            404,
            &answer.body,
        );
    }
    assert!(calls(&server, "PATCH", "/api/v1/formations/4/12/")
        .await
        .is_empty());

    let server = MockServer::start().await;
    let invalid = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/accueil-agents/contents/27/complete"))
            .set_json(json!({"chapterId": "accueil-1", "completed": true})),
    )
    .await;
    assert_eq!(invalid.status, 400);
    let paths: Vec<&Value> = invalid.body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["path"])
        .collect();
    assert_eq!(paths, [&json!("params.courseId")]);
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1203_start_returns_the_next_content_and_ignores_its_body() {
    let server = learner_upstream().await;
    for body in [
        json!({"source": "catalog' AND '1'='1"}),
        json!({"source": "../../../../etc/passwd"}),
        json!({}),
    ] {
        let answer = send(
            &server,
            agent(TestRequest::post().uri("/elearning/courses/4/start")).set_json(body),
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_contract(
            "POST",
            "/elearning/courses/{courseId}/start",
            200,
            &answer.body,
        );
        assert_eq!(
            (&answer.body["nextContentId"], &answer.body["redirectUrl"]),
            (&json!("29"), &json!("/courses/4"))
        );
        assert_eq!(answer.body["course"]["progress"], 50);
    }
    let missing = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/77/start")),
    )
    .await;
    assert_eq!(
        missing.body,
        json!({"error": {"code": "NOT_FOUND", "message": "Course not found.", "details": [{"path": "params.courseId", "message": "No course 77."}]}})
    );
    assert!(requests(&server)
        .await
        .iter()
        .all(|request| request.method.as_str() == "GET"));

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        CATALOG,
        ResponseTemplate::new(500).set_body_string("Database error formations"),
    )
    .await;
    let broken = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/start")),
    )
    .await;
    assert_eq!(broken.status, 502);
    assert!(!broken.body.to_string().contains("Database"));
}

const ADMIN_ENROLMENTS_OF_1: &str = "/api/v1/admin/elearning/users/1/";
const ADMIN_COURSE_4: &str = "/api/v1/admin/elearning/formations/4/";

/// The upstream of `mair_1484_*`: the catalogue holds course 4 for the caller, the enrolments of administrator 1 are
/// `formations`, and the enrolment route answers 200.
async fn start_upstream(formations: Value) -> MockServer {
    let server = learner_upstream().await;
    on(
        &server,
        "GET",
        ADMIN_ENROLMENTS_OF_1,
        ok(json!({"formations": formations})),
    )
    .await;
    on(&server, "POST", ADMIN_COURSE_4, ResponseTemplate::new(200)).await;
    server
}

#[actix_web::test]
#[serial]
async fn mair_1484_start_enrols_an_administrator_who_is_not_enrolled_in_the_course() {
    let server = start_upstream(json!([enrolment(7, "InProgress")])).await;
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/courses/4/start")),
    )
    .await;

    assert_eq!(answer.status, 200);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/start",
        200,
        &answer.body,
    );
    assert_eq!(answer.body["redirectUrl"], "/courses/4");
    let registered = calls(&server, "POST", ADMIN_COURSE_4).await;
    assert_eq!(registered.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&registered[0].body).unwrap(),
        json!({"user_id": 1})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1484_start_keeps_the_enrolment_and_progress_of_an_enrolled_administrator() {
    let server = start_upstream(json!([enrolment(4, "InProgress")])).await;
    for _ in 0..2 {
        let answer = send(
            &server,
            admin(TestRequest::post().uri("/elearning/courses/4/start")),
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["course"]["progress"], 50);
    }
    assert!(calls(&server, "POST", ADMIN_COURSE_4).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1484_start_never_enrols_an_agent_nor_reads_the_administration_routes() {
    let server = start_upstream(json!([])).await;
    // An agent whose role is read from Core (`User`), and one whose token says `User`.
    for request in [
        agent(TestRequest::post().uri("/elearning/courses/4/start")),
        as_user(
            TestRequest::post().uri("/elearning/courses/4/start"),
            2,
            "User",
        ),
    ] {
        let answer = send(&server, request).await;
        assert_eq!(answer.status, 200);
    }
    assert!(requests(&server).await.iter().all(|request| {
        !request.url.path().starts_with("/api/v1/admin/") && request.method.as_str() == "GET"
    }));
}

#[actix_web::test]
#[serial]
async fn mair_1484_start_enrols_an_administrator_known_only_by_the_core_profile() {
    // The token has no role claim: the administrator comes from Core. The caller is user 2.
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        ME,
        ok(core_me(json!({"roles": ["Admin"], "is_admin": true}))),
    )
    .await;
    on(&server, "GET", CATALOG, ok(enrolments(false))).await;
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/users/2/",
        ok(json!({"formations": []})),
    )
    .await;
    on(&server, "POST", ADMIN_COURSE_4, ResponseTemplate::new(200)).await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/start")),
    )
    .await;
    assert_eq!(answer.status, 200);
    let registered = calls(&server, "POST", ADMIN_COURSE_4).await;
    assert_eq!(registered.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&registered[0].body).unwrap(),
        json!({"user_id": 2})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1484_start_does_not_enrol_for_an_unknown_course_and_hides_an_enrolment_failure() {
    let server = start_upstream(json!([])).await;
    let missing = send(
        &server,
        admin(TestRequest::post().uri("/elearning/courses/77/start")),
    )
    .await;
    assert_eq!(missing.status, 404);
    assert!(calls(&server, "POST", ADMIN_COURSE_4).await.is_empty());

    let server = learner_upstream().await;
    on(
        &server,
        "GET",
        ADMIN_ENROLMENTS_OF_1,
        ok(json!({"formations": []})),
    )
    .await;
    on(&server, "POST", ADMIN_COURSE_4, refused(500)).await;
    let broken = send(
        &server,
        admin(TestRequest::post().uri("/elearning/courses/4/start")),
    )
    .await;
    assert_eq!(broken.status, 502);
    assert!(!broken.body.to_string().contains("upstream detail"));
}

#[actix_web::test]
#[serial]
async fn rating_a_course_stores_it_upstream_and_maps_the_refusals() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/formations/4/rating/"))
        .and(body_json(json!({"rating": 5})))
        .respond_with(ok(
            json!({"rating_average": 4.5, "rating_count": 12, "my_rating": 5}),
        ))
        .mount(&server)
        .await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/rating"))
            .set_json(json!({"rating": 5})),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/rating",
        200,
        &answer.body,
    );
    assert_eq!(
        answer.body,
        json!({"rating": 4.5, "ratingCount": 12, "ratingLabel": "4,5 (12 avis)", "myRating": 5, "ratingDistribution": {}, "submitted": true})
    );

    for (upstream, status, message) in [
        (403, 404, "Course not found."),
        (404, 404, "Course not found."),
        (409, 409, "The course must be completed before it is rated."),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "POST",
            "/api/v1/formations/4/rating/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::post().uri("/elearning/courses/4/rating"))
                .set_json(json!({"rating": 3})),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (status, &json!(message))
        );
        assert_contract(
            "POST",
            "/elearning/courses/{courseId}/rating",
            status,
            &answer.body,
        );
        assert_eq!(requests(&server).await.len(), 1, "a POST is not retried");
    }

    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        "/api/v1/formations/4/rating/",
        ok(json!({"rating": 5})),
    )
    .await;
    let invalid = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/rating"))
            .set_json(json!({"rating": 7})),
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert!(requests(&server).await.is_empty());
    let broken = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/rating"))
            .set_json(json!({"rating": 5})),
    )
    .await;
    assert_eq!(broken.status, 502);

    let unparsable = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/rating"))
            .insert_header((header::CONTENT_TYPE, "application/json"))
            .set_payload("{\"rating\""),
    )
    .await;
    assert_eq!(
        (unparsable.status, unparsable.body),
        (400, error_body("BAD_REQUEST", "Invalid request"))
    );
}

/// MAIR-1487: the API refuses a comment with a control character in 400, which answered 502 (ZAP gate).
#[actix_web::test]
#[serial]
async fn mair_1487_a_comment_the_api_refuses_answers_400() {
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        "/api/v1/formations/4/reviews/",
        refused(400),
    )
    .await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/reviews"))
            .set_json(json!({"rating": 3, "comment": "Avis\u{0}"})),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/reviews",
        400,
        &answer.body,
    );
}

#[actix_web::test]
#[serial]
async fn written_reviews_are_published_and_listed_upstream_and_refusals_are_mapped() {
    let upstream_review = json!({"id": 2, "author": "Claire Martin", "rating": 4, "comment": "Formation claire et utile.", "updated_at": "2026-12-11T10:00:00Z"});
    let review = json!({"id": "2", "author": "Claire Martin", "rating": 4, "comment": "Formation claire et utile.", "updatedAt": "2026-12-11T10:00:00Z"});

    // MAIR-1433: publishing sends the rating and the trimmed comment, and answers the review as the fronts read it.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/formations/4/reviews/"))
        .and(body_json(
            json!({"rating": 4, "comment": "Formation claire et utile."}),
        ))
        .respond_with(ok(upstream_review.clone()))
        .mount(&server)
        .await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/reviews"))
            .set_json(json!({"rating": 4, "comment": "  Formation claire et utile.  "})),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/reviews",
        200,
        &answer.body,
    );
    assert_eq!(answer.body, review);

    // Reading lists the reviews of the course.
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/reviews/",
        ok(json!({"reviews": [upstream_review]})),
    )
    .await;
    let listed = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/reviews")),
    )
    .await;
    assert_eq!(listed.status, 200);
    assert_contract(
        "GET",
        "/elearning/courses/{courseId}/reviews",
        200,
        &listed.body,
    );
    assert_eq!(listed.body, json!({"reviews": [review]}));

    for (upstream, status, message) in [
        (403, 404, "Course not found."),
        (404, 404, "Course not found."),
        (
            409,
            409,
            "The course must be completed before it is reviewed.",
        ),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "POST",
            "/api/v1/formations/4/reviews/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::post().uri("/elearning/courses/4/reviews"))
                .set_json(json!({"rating": 3, "comment": "Avis"})),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (status, &json!(message))
        );
        assert_contract(
            "POST",
            "/elearning/courses/{courseId}/reviews",
            status,
            &answer.body,
        );
        assert_eq!(requests(&server).await.len(), 1, "a POST is not retried");
    }
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/reviews/",
        refused(403),
    )
    .await;
    let refused_read = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/reviews")),
    )
    .await;
    assert_eq!(refused_read.status, 404);
    assert_contract(
        "GET",
        "/elearning/courses/{courseId}/reviews",
        404,
        &refused_read.body,
    );

    // A blank or missing comment, or a rating outside 1 to 5, never reaches the upstream.
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        "/api/v1/formations/4/reviews/",
        ok(json!({})),
    )
    .await;
    for body in [
        json!({"rating": 4, "comment": "   "}),
        json!({"rating": 4}),
        json!({"rating": 7, "comment": "Avis"}),
    ] {
        let invalid = send(
            &server,
            agent(TestRequest::post().uri("/elearning/courses/4/reviews")).set_json(body),
        )
        .await;
        assert_eq!(invalid.status, 400);
    }
    assert!(requests(&server).await.is_empty());

    // An answer that is not a review is a 502.
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        "/api/v1/formations/4/reviews/",
        ok(json!({"id": 2})),
    )
    .await;
    let broken = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/reviews"))
            .set_json(json!({"rating": 4, "comment": "Avis"})),
    )
    .await;
    assert_eq!(broken.status, 502);
}

#[actix_web::test]
#[serial]
async fn training_time_maps_the_yearly_summary() {
    let summary = json!({"year": 2026, "annual_goal_minutes": 600, "time_spent_seconds": 5400, "completed_count": 1, "formations": [
        {"id": 4, "name": "RGPD pour les agents", "status": "Completed", "time_spent_seconds": 3600, "completed_at": "2026-03-20T16:40:00Z"},
        {"id": 9, "name": "Accueil du public", "status": "InProgress", "time_spent_seconds": 1800, "completed_at": null},
        {"id": 10, "name": "Archives", "status": "Error", "time_spent_seconds": 0},
    ]});
    let server = MockServer::start().await;
    on(&server, "GET", "/api/v1/formations/summary/", ok(summary)).await;
    let answer = send(
        &server,
        agent(TestRequest::get().uri("/elearning/training-time?year=2026")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract("GET", "/elearning/training-time", 200, &answer.body);
    assert_eq!(
        answer.body,
        json!({"year": 2026, "goalMinutes": 600, "timeSpentSeconds": 5400, "completedCount": 1, "courses": [
            {"id": "4", "title": "RGPD pour les agents", "status": "completed", "timeSpentSeconds": 3600, "completedAt": "2026-03-20T16:40:00Z"},
            {"id": "9", "title": "Accueil du public", "status": "in-progress", "timeSpentSeconds": 1800, "completedAt": null},
            {"id": "10", "title": "Archives", "status": "not-started", "timeSpentSeconds": 0, "completedAt": null},
        ]})
    );
    let _ = send(
        &server,
        agent(TestRequest::get().uri("/elearning/training-time")),
    )
    .await;
    let queries: Vec<Option<String>> = requests(&server)
        .await
        .iter()
        .map(|r| r.url.query().map(str::to_owned))
        .collect();
    assert_eq!(queries, [Some("year=2026".to_owned()), None]);

    for year in ["1999", "2101", "soon"] {
        let server = MockServer::start().await;
        let answer = send(
            &server,
            agent(TestRequest::get().uri(&format!("/elearning/training-time?year={year}"))),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["details"][0]["path"]),
            (400, &json!("query.year"))
        );
        assert!(requests(&server).await.is_empty());
    }

    let server = MockServer::start().await;
    on(&server, "GET", "/api/v1/formations/summary/", refused(400)).await;
    let refused_year = send(
        &server,
        agent(TestRequest::get().uri("/elearning/training-time?year=2026")),
    )
    .await;
    assert_eq!(
        refused_year.body["error"]["details"],
        json!([{"path": "query.year", "message": "Expected a year from 2000 to 2100."}])
    );
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/summary/",
        ok(json!({"year": 2026})),
    )
    .await;
    assert_eq!(
        send(
            &server,
            agent(TestRequest::get().uri("/elearning/training-time"))
        )
        .await
        .status,
        502
    );
}

fn pdf_reply(disposition: Option<&str>) -> ResponseTemplate {
    let reply = ResponseTemplate::new(200).set_body_raw(PDF.as_bytes().to_vec(), "application/pdf");
    match disposition {
        Some(value) => reply.insert_header("Content-Disposition", value),
        None => reply,
    }
}

#[actix_web::test]
#[serial]
async fn the_attestation_pdf_is_relayed_with_a_safe_file_name() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/formations/4/certificate/"))
        .and(has_header("accept", "application/pdf"))
        .respond_with(pdf_reply(Some(
            "attachment; filename=\"attestation-4.pdf\"",
        )))
        .mount(&server)
        .await;
    let answer = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/certificate")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.headers.get(header::CONTENT_TYPE).unwrap(),
        "application/pdf"
    );
    assert_eq!(
        answer.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment; filename=\"attestation-4.pdf\""
    );
    assert_eq!(
        answer.headers.get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(answer.bytes, PDF.as_bytes());

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/certificate/",
        pdf_reply(Some("attachment; filename=\"../../etc/passwd\"")),
    )
    .await;
    let renamed = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/certificate")),
    )
    .await;
    assert_eq!(
        renamed.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment; filename=\"attestation-4.pdf\""
    );

    for (upstream, status, message) in [
        (403, 404, "Course not found."),
        (404, 404, "Course not found."),
        (409, 409, "The course is not completed yet."),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            "/api/v1/formations/4/certificate/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::get().uri("/elearning/courses/4/certificate")),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (status, &json!(message))
        );
        assert_contract(
            "GET",
            "/elearning/courses/{courseId}/certificate",
            status,
            &answer.body,
        );
    }

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/certificate/",
        ok(json!({"oops": true})),
    )
    .await;
    let broken = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/certificate")),
    )
    .await;
    assert_eq!(
        (broken.status, &broken.body["error"]["message"]),
        (502, &json!("The ELEARNING_API answer is invalid."))
    );
}

#[actix_web::test]
#[serial]
async fn the_attestations_of_a_year_are_relayed_and_named_after_the_year() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/formations/certificates/"))
        .and(query_param("year", "2026"))
        .respond_with(pdf_reply(None))
        .mount(&server)
        .await;
    let answer = send(
        &server,
        agent(TestRequest::get().uri("/elearning/certificates?year=2026")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment; filename=\"attestations-2026.pdf\""
    );
    assert_eq!(answer.bytes, PDF.as_bytes());

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/certificates/",
        pdf_reply(None),
    )
    .await;
    let current = send(
        &server,
        agent(TestRequest::get().uri("/elearning/certificates")),
    )
    .await;
    let year = chrono::Datelike::year(&chrono::Utc::now());
    assert_eq!(
        current
            .headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap(),
        format!("attachment; filename=\"attestations-{year}.pdf\"")
    );

    for (upstream, message) in [
        (404, "No course completed during this year."),
        (400, "Invalid year."),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            "/api/v1/formations/certificates/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::get().uri("/elearning/certificates?year=2025")),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (upstream, &json!(message))
        );
        assert_contract("GET", "/elearning/certificates", upstream, &answer.body);
    }
}

#[actix_web::test]
#[serial]
async fn a_stored_file_is_opened_through_its_signed_url() {
    let route = "/elearning/courses/{courseId}/chapters/{chapterId}/contents/{contentId}/file";
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/11/27/",
        ok(json!({"url": "https://s3.example/principes.pdf?X-Amz-Signature=abc"})),
    )
    .await;
    let answer = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/chapters/11/contents/27/file")),
    )
    .await;
    assert_eq!(
        (answer.status, &answer.body),
        (
            200,
            &json!({"url": "https://s3.example/principes.pdf?X-Amz-Signature=abc"})
        )
    );
    assert_contract("GET", route, 200, &answer.body);

    for (upstream, message, at) in [
        (403, "Course not found.", "params.courseId"),
        (404, "File not found.", "params.contentId"),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            "/api/v1/formations/4/11/30/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::get().uri("/elearning/courses/4/chapters/11/contents/30/file")),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (404, &json!(message))
        );
        assert_eq!(answer.body["error"]["details"][0]["path"], at);
        assert_contract("GET", route, 404, &answer.body);
    }

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/11/27/",
        ok(json!({"url": ""})),
    )
    .await;
    let invalid = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/chapters/intro/contents/27/file")),
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert!(requests(&server).await.is_empty());
    let broken = send(
        &server,
        agent(TestRequest::get().uri("/elearning/courses/4/chapters/11/contents/27/file")),
    )
    .await;
    assert_eq!(broken.status, 502);
}

// --- Administration ---

const FORMATIONS: &str = "/api/v1/admin/elearning/formations/";

fn simple_course() -> Value {
    json!({"id": "contract-mock-course", "title": "Accessibilité numérique",
        "description": "Rendre les démarches en ligne accessibles.", "duration": "45 min"})
}

#[actix_web::test]
#[serial]
async fn a_core_admin_role_creates_updates_and_deletes_courses() {
    for roles in [json!(["Admin"]), json!(["User", "Admin"])] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            ME,
            ok(core_me(json!({"roles": roles, "is_admin": true}))),
        )
        .await;
        on(&server, "POST", FORMATIONS, ok(json!({"id": 42}))).await;
        on(
            &server,
            "PATCH",
            "/api/v1/admin/elearning/formations/4/",
            ok(json!({"id": 4})),
        )
        .await;
        on(
            &server,
            "DELETE",
            "/api/v1/admin/elearning/formations/4/",
            ResponseTemplate::new(204),
        )
        .await;

        let created = send(
            &server,
            agent(TestRequest::post().uri("/elearning/admin/courses")).set_json(simple_course()),
        )
        .await;
        assert_eq!(created.status, 201, "{roles}");
        assert_contract("POST", "/elearning/admin/courses", 201, &created.body);
        assert_eq!(created.body["id"], "42");
        assert_eq!(created.body["course"]["id"], "42");
        assert_eq!(created.body["course"]["mandatory"], false);
        assert_eq!(created.body["course"]["source"], "internal");
        let updated = send(
            &server,
            agent(TestRequest::patch().uri("/elearning/admin/courses/4")).set_json(simple_course()),
        )
        .await;
        assert_eq!((updated.status, &updated.body["id"]), (200, &json!("4")));
        assert_contract(
            "PATCH",
            "/elearning/admin/courses/{courseId}",
            200,
            &updated.body,
        );
        let removed = send(
            &server,
            agent(TestRequest::delete().uri("/elearning/admin/courses/4")),
        )
        .await;
        assert_eq!(
            (removed.status, &removed.body),
            (200, &json!({"deleted": true, "courseId": "4"}))
        );
        assert_contract(
            "DELETE",
            "/elearning/admin/courses/{courseId}",
            200,
            &removed.body,
        );

        let sent: Value =
            serde_json::from_slice(&calls(&server, "POST", FORMATIONS).await[0].body).unwrap();
        assert_eq!(
            sent,
            json!({"name": "Accessibilité numérique", "description": "Rendre les démarches en ligne accessibles.", "category": null,
                "level": null, "is_mandatory": false, "deadline": null, "source": "internal", "instructor": null, "modules": []})
        );
    }
}

fn edited_course() -> Value {
    json!({
        "id": "4", "title": "  RGPD pour les agents  ", "description": "Les bases", "category": "Juridique",
        "levelBadge": {"label": "Avancé"}, "titleBadge": {"label": "Obligatoire", "variant": "mandatory"},
        "deadline": "1er mars 2027", "source": "platform",
        "details": {"title": "RGPD", "description": "Les bases", "instructor": "DPO", "chapters": [
            {"id": "11", "title": "Les principes", "contents": [
                {"id": "27", "title": "Guide", "type": "pdf", "duration": "1 h 30", "required": true},
                {"id": "new-1", "title": "CNIL", "type": "link", "href": "https://www.cnil.fr/", "duration": "12:30", "required": false, "description": "Site"},
            ]},
            {"id": "chapter-new", "title": "Quiz", "description": "  ", "contents": [{"id": "q", "title": "Quiz", "type": "quiz", "durationSeconds": 300}]},
        ]},
    })
}

#[actix_web::test]
#[serial]
async fn mair_1150_patch_maps_the_course_of_the_front_and_keeps_the_existing_rows() {
    let server = MockServer::start().await;
    on(
        &server,
        "PATCH",
        "/api/v1/admin/elearning/formations/4/",
        ok(json!({"id": 4})),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::patch().uri("/elearning/admin/courses/4")).set_json(edited_course()),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract(
        "PATCH",
        "/elearning/admin/courses/{courseId}",
        200,
        &answer.body,
    );
    let sent: Value = serde_json::from_slice(&requests(&server).await[0].body).unwrap();
    assert_eq!(
        sent,
        json!({"name": "RGPD pour les agents", "description": "Les bases", "category": "Juridique", "level": "advanced",
            "is_mandatory": true, "deadline": "2027-03-01", "source": "platform", "instructor": "DPO", "modules": [
            {"id": 11, "name": "Les principes", "description": null, "files": [
                {"id": 27, "title": "Guide", "description": null, "file_type": "pdf", "duration_seconds": 5400, "is_required": true},
                {"title": "CNIL", "description": "Site", "file_type": "link", "duration_seconds": 750, "is_required": false, "url": "https://www.cnil.fr/"},
            ]},
            {"name": "Quiz", "description": null, "files": [{"title": "Quiz", "description": null, "file_type": "quiz", "duration_seconds": 300, "is_required": true}]},
        ]})
    );
    let course = &answer.body["course"];
    assert_eq!(
        course["levelBadge"],
        json!({"label": "Avancé", "variant": "advanced"})
    );
    assert_eq!(
        course["titleBadge"],
        json!({"label": "Obligatoire", "variant": "mandatory"})
    );
    assert_eq!(
        (&course["deadline"], &course["title"]),
        (&json!("2027-03-01"), &json!("RGPD pour les agents"))
    );
    assert_eq!(
        requests(&server).await.len(),
        1,
        "the role claim is enough: no Core read"
    );
}

#[actix_web::test]
#[serial]
async fn mair_1500_the_course_and_chapter_durations_of_an_older_client_are_accepted_but_never_sent()
{
    let server = MockServer::start().await;
    on(&server, "POST", FORMATIONS, ok(json!({"id": 42}))).await;
    on(
        &server,
        "PATCH",
        "/api/v1/admin/elearning/formations/42/",
        ok(json!({"id": 42})),
    )
    .await;
    let course = json!({
        "id": "42", "title": "Durées", "description": "D", "duration": "99 h", "durationSeconds": 356_400,
        "details": {"title": "Durées", "description": "D", "duration": "77 h", "chapters": [
            {"id": "c", "title": "Chapitre", "duration": "88 h", "durationSeconds": 316_800, "contents": [
                {"id": "a", "title": "Lien", "type": "link", "href": "https://www.cnil.fr/", "duration": "10 min"},
                {"id": "b", "title": "Quiz", "type": "quiz", "durationSeconds": 300},
            ]},
        ]},
    });
    let created = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(course.clone()),
    )
    .await;
    assert_eq!(created.status, 201);
    assert_contract("POST", "/elearning/admin/courses", 201, &created.body);
    let updated = send(
        &server,
        admin(TestRequest::patch().uri("/elearning/admin/courses/42")).set_json(course),
    )
    .await;
    assert_eq!(updated.status, 200);
    assert_contract(
        "PATCH",
        "/elearning/admin/courses/{courseId}",
        200,
        &updated.body,
    );
    for sent in [
        calls(&server, "POST", FORMATIONS).await,
        calls(&server, "PATCH", "/api/v1/admin/elearning/formations/42/").await,
    ] {
        let body: Value = serde_json::from_slice(&sent[0].body).unwrap();
        let object = body.as_object().unwrap();
        assert!(!object.keys().any(|key| key.contains("duration")), "{body}");
        let module = body["modules"][0].as_object().unwrap();
        assert!(!module.keys().any(|key| key.contains("duration")), "{body}");
        assert_eq!(
            (
                &body["modules"][0]["files"][0]["duration_seconds"],
                &body["modules"][0]["files"][1]["duration_seconds"]
            ),
            (&json!(600), &json!(300))
        );
    }
}

#[actix_web::test]
#[serial]
async fn post_sends_no_id_and_refused_values_are_400s_naming_each_field() {
    let server = MockServer::start().await;
    on(&server, "POST", FORMATIONS, ok(json!({"id": 43}))).await;
    let mut fresh = edited_course();
    fresh["level"] = json!("beginner");
    fresh["mandatory"] = json!(false);
    fresh["deadline"] = json!("2027-01-15T00:00:00Z");
    let link = fresh["details"]["chapters"][0]["contents"][1].clone();
    fresh["details"]["chapters"] =
        json!([{"id": "11", "title": "Les principes", "contents": [link]}]);
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(fresh),
    )
    .await;
    assert_eq!(answer.status, 201);
    assert_contract("POST", "/elearning/admin/courses", 201, &answer.body);
    let sent: Value = serde_json::from_slice(&requests(&server).await[0].body).unwrap();
    assert_eq!(
        (&sent["level"], &sent["is_mandatory"], &sent["deadline"]),
        (&json!("beginner"), &json!(false), &json!("2027-01-15"))
    );
    assert!(sent["modules"][0].get("id").is_none());
    assert!(answer.body["course"].get("titleBadge").is_none());

    let server = MockServer::start().await;
    let mut invalid = edited_course();
    invalid["title"] = json!(" ");
    invalid["deadline"] = json!("bientôt");
    invalid["details"]["chapters"] = json!([{"id": "n", "title": "Nouveau", "contents": [
        {"id": "n1", "title": "Vidéo", "type": "video"},
        {"id": "n4", "title": "Audio", "type": "audio", "uploadKey": "formations/pdf/x/a.pdf"},
        {"id": "n2", "title": "Lien", "type": "link", "href": "http://insecure.example"},
        {"id": "n3", "title": "Quiz", "type": "quiz", "duration": "deux heures"},
    ]}]);
    let answer = send(
        &server,
        admin(TestRequest::patch().uri("/elearning/admin/courses/4")).set_json(invalid),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_contract(
        "PATCH",
        "/elearning/admin/courses/{courseId}",
        400,
        &answer.body,
    );
    let paths: Vec<&str> = answer.body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "body.title",
            "body.deadline",
            "body.details.chapters.0.contents.0.uploadKey",
            "body.details.chapters.0.contents.1.type",
            "body.details.chapters.0.contents.2.href",
            "body.details.chapters.0.contents.3.duration",
        ]
    );
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1509_a_course_title_holding_markup_is_refused_on_creation_and_update() {
    let server = MockServer::start().await;
    on(&server, "POST", FORMATIONS, ok(json!({"id": 42}))).await;
    on(
        &server,
        "PATCH",
        "/api/v1/admin/elearning/formations/42/",
        ok(json!({"id": 42})),
    )
    .await;
    let requests_for = |title: &str| {
        let mut course = simple_course();
        course["title"] = json!(title);
        [
            (
                "POST",
                "/elearning/admin/courses",
                201,
                admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(course.clone()),
            ),
            (
                "PATCH",
                "/elearning/admin/courses/{courseId}",
                200,
                admin(TestRequest::patch().uri("/elearning/admin/courses/42")).set_json(course),
            ),
        ]
    };
    for (method, route, _, request) in requests_for(r#"<a href="https://evil.example">x</a>"#) {
        let answer = send(&server, request).await;
        assert_eq!(answer.status, 400, "{method}");
        assert_contract(method, route, 400, &answer.body);
        assert_eq!(
            answer.body["error"]["details"],
            json!([{"path": "body.title", "message": "Must not contain < or >"}])
        );
    }
    assert!(requests(&server).await.is_empty(), "nothing is sent");

    let title = "Été & \"budget\" : l'essentiel";
    for (method, route, status, request) in requests_for(title) {
        let answer = send(&server, request).await;
        assert_eq!(answer.status, status, "{method}");
        assert_contract(method, route, status, &answer.body);
        assert_eq!(answer.body["course"]["title"], title);
    }
    for sent in requests(&server).await {
        let body: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(body["name"], title);
    }
}

#[actix_web::test]
#[serial]
async fn an_e_learning_400_on_a_course_names_the_field_without_relaying_its_text() {
    for (text, at) in [
        ("url must be an absolute https URL", Some("body.href")),
        (
            "modules[0].files[1].duration_seconds is negative",
            Some("body.duration"),
        ),
        ("invalid request", None),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "POST",
            FORMATIONS,
            ResponseTemplate::new(400).set_body_string(text),
        )
        .await;
        let answer = send(
            &server,
            admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(simple_course()),
        )
        .await;
        assert_eq!(answer.status, 400);
        assert_contract("POST", "/elearning/admin/courses", 400, &answer.body);
        assert_eq!(
            answer.body["error"]["message"],
            "The e-learning service refused the course."
        );
        let details = at.map_or(
            json!([]),
            |at| json!([{"path": at, "message": "Refused by the e-learning service."}]),
        );
        assert_eq!(answer.body["error"]["details"], details);
        assert!(!answer.body.to_string().contains(text));
    }
    for (verb, upstream) in [
        ("PATCH", 404),
        ("PATCH", 403),
        ("DELETE", 404),
        ("DELETE", 403),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            verb,
            "/api/v1/admin/elearning/formations/4/",
            refused(upstream),
        )
        .await;
        let request = TestRequest::default()
            .method(verb.parse().unwrap())
            .uri("/elearning/admin/courses/4");
        let request = if verb == "PATCH" {
            request.set_json(simple_course())
        } else {
            request
        };
        let answer = send(&server, admin(request)).await;
        assert_eq!(answer.status, upstream, "{verb} {upstream}");
        assert_contract(
            verb,
            "/elearning/admin/courses/{courseId}",
            upstream,
            &answer.body,
        );
    }
}

#[actix_web::test]
#[serial]
async fn reminders_go_to_every_late_agent_or_to_the_given_ones() {
    let route = "/elearning/admin/courses/{courseId}/reminders";
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        "/api/v1/admin/elearning/formations/1010/reminders/",
        ok(json!({"sent": 3})),
    )
    .await;
    let all = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/1010/reminders")),
    )
    .await;
    let some = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/1010/reminders"))
            .set_json(json!({"userIds": ["42", "7"]})),
    )
    .await;
    for answer in [&all, &some] {
        assert_eq!((answer.status, &answer.body), (200, &json!({"sent": 3})));
        assert_contract("POST", route, 200, &answer.body);
    }
    let bodies: Vec<Value> = requests(&server)
        .await
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(bodies, [json!({}), json!({"user_ids": [42, 7]})]);

    for (upstream, message) in [
        (404, "Course not found."),
        (409, "Reminders are only sent for a mandatory course."),
        (403, "This action is restricted to administrators."),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "POST",
            "/api/v1/admin/elearning/formations/4/reminders/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            admin(TestRequest::post().uri("/elearning/admin/courses/4/reminders"))
                .set_json(json!({})),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (upstream, &json!(message))
        );
        assert_contract("POST", route, upstream, &answer.body);
    }

    let server = MockServer::start().await;
    let user = send(
        &server,
        as_user(
            TestRequest::post().uri("/elearning/admin/courses/4/reminders"),
            2,
            "User",
        )
        .set_json(json!({})),
    )
    .await;
    assert_eq!(user.status, 403);
    let invalid = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/4/reminders"))
            .set_json(json!({"userIds": ["alice"]})),
    )
    .await;
    assert_eq!(
        (invalid.status, &invalid.body["error"]["details"][0]["path"]),
        (400, &json!("body.userIds.0"))
    );
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn the_indicators_are_mapped_and_reserved_to_administrators() {
    let server = MockServer::start().await;
    on(&server, "GET", "/api/v1/admin/elearning/stats/", ok(json!({
        "internal_courses": 12, "platform_courses": 30, "mandatory_internal_courses": 3, "agents": 120, "participants": 95,
        "participation_rate": 79.2, "average_completion": 61.4, "late_mandatory": 1,
        "by_service": [
            {"service_id": 3, "service_name": "Urbanisme", "agents": 25, "participants": 20, "participation_rate": 80},
            {"service_id": null, "service_name": null, "agents": 5, "participants": 1, "participation_rate": 20},
        ],
        "by_formation": [{"id": 4, "name": "RGPD", "source": "internal", "is_mandatory": true, "enrolled": 40, "completed": 12, "average_progress": 47.5}],
        "late_agents": [{"user_id": 42, "first_name": "Alice", "last_name": "Martin", "formation_id": 4, "formation_name": "RGPD",
            "deadline": "2026-06-30", "progress": 50, "last_reminder_at": null}],
    }))).await;
    let answer = send(
        &server,
        admin(TestRequest::get().uri("/elearning/admin/stats")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract("GET", "/elearning/admin/stats", 200, &answer.body);
    assert_eq!(
        answer.body,
        json!({
            "internalCourses": 12, "platformCourses": 30, "mandatoryInternalCourses": 3, "agents": 120, "participants": 95,
            "participationRate": 79.2, "averageCompletion": 61.4, "lateMandatory": 1,
            "byService": [
                {"serviceId": "3", "serviceName": "Urbanisme", "agents": 25, "participants": 20, "participationRate": 80},
                {"serviceId": null, "serviceName": null, "agents": 5, "participants": 1, "participationRate": 20},
            ],
            "byCourse": [{"id": "4", "title": "RGPD", "source": "internal", "mandatory": true, "enrolled": 40, "completed": 12, "averageProgress": 47.5}],
            "lateAgents": [{"userId": "42", "firstName": "Alice", "lastName": "Martin", "courseId": "4", "courseTitle": "RGPD",
                "deadline": "2026-06-30", "progress": 50, "lastReminderAt": null}],
        })
    );

    let server = MockServer::start().await;
    let user = send(
        &server,
        as_user(TestRequest::get().uri("/elearning/admin/stats"), 2, "User"),
    )
    .await;
    assert_eq!(user.status, 403);
    assert_contract("GET", "/elearning/admin/stats", 403, &user.body);
    assert!(requests(&server).await.is_empty());

    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/stats/",
        refused(403),
    )
    .await;
    assert_eq!(
        send(
            &server,
            admin(TestRequest::get().uri("/elearning/admin/stats"))
        )
        .await
        .status,
        403
    );
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/stats/",
        ok(json!({"agents": 1})),
    )
    .await;
    assert_eq!(
        send(
            &server,
            admin(TestRequest::get().uri("/elearning/admin/stats"))
        )
        .await
        .status,
        502
    );
}

fn learner(user_id: i64, first: &str, last: &str, fields: Value) -> Value {
    let mut learner = json!({"user_id": user_id, "first_name": first, "last_name": last, "status": "NotStarted", "progress": 0,
        "started_at": null, "completed_at": null, "last_activity_at": null, "last_reminder_at": null});
    for (key, value) in fields.as_object().unwrap() {
        learner[key] = value.clone();
    }
    learner
}

#[actix_web::test]
#[serial]
async fn mair_817_the_learners_of_a_course_are_read_one_page_at_a_time() {
    let route = "/elearning/admin/courses/{courseId}/learners";
    let learners_path = "/api/v1/admin/elearning/formations/4/learners/";
    let server = MockServer::start().await;
    on(&server, "GET", learners_path, ok(json!({"formation_id": 4, "total": 11, "limit": 3, "offset": 8, "learners": [
        learner(1, "Security", "Admin", json!({"status": "Completed", "progress": 100, "started_at": "2026-03-02T09:15:00",
            "completed_at": "2026-03-04T10:00:00", "last_activity_at": "2026-03-04T10:00:00"})),
        learner(2, "Jean Pierre", "Durand", json!({"status": "InProgress", "progress": 33.4})),
        learner(5, "Nina", "Roy", json!({})),
    ]}))).await;
    let answer = send(
        &server,
        admin(TestRequest::get().uri("/elearning/admin/courses/4/learners?limit=3&offset=8")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract("GET", route, 200, &answer.body);
    assert_eq!(
        (&answer.body["total"], &answer.body["nextOffset"]),
        (&json!(11), &Value::Null)
    );
    assert_eq!(
        answer.body["learners"][0],
        json!({"userId": "1", "name": "Security Admin", "firstName": "Security", "lastName": "Admin", "status": "completed",
            "progress": 100, "startedAt": "2026-03-02T09:15:00", "completedAt": "2026-03-04T10:00:00",
            "lastActivityAt": "2026-03-04T10:00:00", "lastReminderAt": null})
    );
    assert_eq!(
        (
            &answer.body["learners"][1]["status"],
            &answer.body["learners"][1]["progress"]
        ),
        (&json!("in-progress"), &json!(33))
    );
    assert_eq!(
        requests(&server).await[0].url.query(),
        Some("limit=3&offset=8")
    );

    let server = MockServer::start().await;
    let page: Vec<Value> = (1..=50)
        .map(|i| learner(i, "Agent", &i.to_string(), json!({})))
        .collect();
    on(
        &server,
        "GET",
        learners_path,
        ok(json!({"formation_id": 4, "total": 120, "limit": 50, "offset": 0, "learners": page})),
    )
    .await;
    let first = send(
        &server,
        admin(TestRequest::get().uri("/elearning/admin/courses/4/learners")),
    )
    .await;
    assert_eq!(
        (
            &first.body["limit"],
            &first.body["offset"],
            &first.body["nextOffset"]
        ),
        (&json!(50), &json!(0), &json!(50))
    );
    assert_eq!(
        requests(&server).await[0].url.query(),
        Some("limit=50&offset=0")
    );

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/formations/404/learners/",
        refused(404),
    )
    .await;
    let unknown = send(
        &server,
        admin(TestRequest::get().uri("/elearning/admin/courses/404/learners")),
    )
    .await;
    assert_eq!(
        (unknown.status, &unknown.body["error"]["message"]),
        (404, &json!("Course not found."))
    );
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        learners_path,
        ok(json!({"formation_id": 4, "total": 1, "learners": [{"user_id": "one"}]})),
    )
    .await;
    assert_eq!(
        send(
            &server,
            admin(TestRequest::get().uri("/elearning/admin/courses/4/learners"))
        )
        .await
        .status,
        502
    );

    let server = MockServer::start().await;
    for uri in [
        "/elearning/admin/courses/abc/learners",
        "/elearning/admin/courses/4/learners?limit=0",
        "/elearning/admin/courses/4/learners?limit=201",
        "/elearning/admin/courses/4/learners?offset=-1",
    ] {
        let answer = send(&server, admin(TestRequest::get().uri(uri))).await;
        assert_eq!(answer.status, 400, "{uri}");
        assert_contract("GET", route, 400, &answer.body);
    }
    let user = send(
        &server,
        as_user(
            TestRequest::get().uri("/elearning/admin/courses/4/learners"),
            2,
            "User",
        ),
    )
    .await;
    assert_eq!(user.status, 403);
    assert!(requests(&server).await.is_empty());
}

fn account(id: i64, first: &str, last: &str) -> Value {
    json!({"id": id, "name": format!("{first} {last}"), "first_name": first, "last_name": last})
}

#[actix_web::test]
#[serial]
async fn mair_817_the_agents_to_enrol_are_read_one_page_at_a_time() {
    let route = "/elearning/admin/agents";
    let users = "/api/v1/admin/elearning/users/";
    let server = MockServer::start().await;
    on(&server, "GET", users, ok(json!({"users": [account(150, "Alice", "Martin"), account(151, "Jean Pierre", "Durand")]}))).await;
    let answer = send(
        &server,
        admin(TestRequest::get().uri("/elearning/admin/agents?limit=2&offset=149")),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract("GET", route, 200, &answer.body);
    assert_eq!(
        answer.body,
        json!({"agents": [
            {"userId": "150", "name": "Alice Martin", "firstName": "Alice", "lastName": "Martin"},
            {"userId": "151", "name": "Jean Pierre Durand", "firstName": "Jean Pierre", "lastName": "Durand"},
        ], "limit": 2, "offset": 149, "nextOffset": 151})
    );
    assert_eq!(
        requests(&server).await[0].url.query(),
        Some("limit=2&offset=149")
    );

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        users,
        ok(json!({"users": [account(150, "Alice", "Martin")]})),
    )
    .await;
    let searched = send(
        &server,
        admin(
            TestRequest::get()
                .uri("/elearning/admin/agents?search=%20martin%20&limit=10&excludeCourseId=7"),
        ),
    )
    .await;
    assert_eq!(
        (searched.status, &searched.body["nextOffset"]),
        (200, &Value::Null)
    );
    assert_eq!(
        requests(&server).await[0].url.query(),
        Some("limit=10&offset=0&search=martin&exclude_formation_id=7")
    );

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        users,
        ok(json!({"users": [{"id": 2, "name": "Perf Tester"}]})),
    )
    .await;
    assert_eq!(
        send(
            &server,
            admin(TestRequest::get().uri("/elearning/admin/agents"))
        )
        .await
        .status,
        502
    );

    let server = MockServer::start().await;
    let long = format!("search={}", "a".repeat(101));
    for query in [
        "limit=0",
        "limit=201",
        "offset=-1",
        "search=",
        long.as_str(),
        "excludeCourseId=0",
        "excludeCourseId=abc",
        "search=%00",
        "search=mar%00tin",
        "search=%27%22%00%3CscrIpt%3E",
        "search=a%1Fb",
        "search=a%7Fb",
    ] {
        let answer = send(
            &server,
            admin(TestRequest::get().uri(&format!("/elearning/admin/agents?{query}"))),
        )
        .await;
        assert_eq!(answer.status, 400, "{query}");
        assert_contract("GET", route, 400, &answer.body);
    }
    let user = send(
        &server,
        as_user(TestRequest::get().uri("/elearning/admin/agents"), 2, "User"),
    )
    .await;
    assert_eq!(user.status, 403);
    assert!(requests(&server).await.is_empty());
}

fn enrolment(id: i64, status: &str) -> Value {
    json!({"id": id, "name": format!("Formation {id}"), "description": "", "progress_status": status, "started_at": null, "completed_at": null})
}

/// The enrolments of the agents of `mair_817_*`: 2 is enrolled in course 7, 5 cannot be read, 999 is unknown.
struct Enrolments;

impl Respond for Enrolments {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        match request.url.path().trim_matches('/').rsplit('/').next() {
            Some("5") => refused(500),
            Some("2") => ok(json!({"formations": [enrolment(7, "InProgress")]})),
            _ => ok(json!({"formations": [enrolment(4, "Completed")]})),
        }
    }
}

struct Registrations;

impl Respond for Registrations {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        if body["user_id"] == 999 {
            refused(404)
        } else {
            ResponseTemplate::new(200)
        }
    }
}

#[actix_web::test]
#[serial]
async fn mair_817_enrolling_agents_reports_each_agent_once() {
    let route = "/elearning/admin/courses/{courseId}/learners";
    let course = "/api/v1/admin/elearning/formations/7/";
    let server = MockServer::start().await;
    on(&server, "GET", course, ok(json!({"modules": []}))).await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            "^/api/v1/admin/elearning/users/[0-9]+/$",
        ))
        .respond_with(Enrolments)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(course))
        .respond_with(Registrations)
        .mount(&server)
        .await;

    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/7/learners"))
            .set_json(json!({"userIds": ["3", "2", "999", "3", "5"]})),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_contract("POST", route, 200, &answer.body);
    assert_eq!(
        answer.body,
        json!({"courseId": "7", "enrolled": ["3"], "alreadyEnrolled": ["2"], "failed": ["999", "5"]})
    );
    let mut registered: Vec<Value> = calls(&server, "POST", course)
        .await
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    registered.sort_by_key(|body| body["user_id"].as_i64());
    assert_eq!(registered, [json!({"user_id": 3}), json!({"user_id": 999})]);
}

/// Counts the requests in flight (every answer is delayed).
struct InFlight(Arc<AtomicUsize>, Arc<AtomicUsize>, Value);

impl Respond for InFlight {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        let now = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        self.1.fetch_max(now, Ordering::SeqCst);
        let counter = Arc::clone(&self.0);
        // The counter drops just before the delayed answer is sent, so that the next call of the same agent never
        // overlaps it.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            counter.fetch_sub(1, Ordering::SeqCst);
        });
        ok(self.2.clone()).set_delay(Duration::from_millis(40))
    }
}

#[actix_web::test]
#[serial]
async fn mair_817_enrols_5_agents_at_a_time_at_most() {
    let server = MockServer::start().await;
    let (current, max) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/formations/7/",
        ok(json!({"modules": []})),
    )
    .await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            "^/api/v1/admin/elearning/users/[0-9]+/$",
        ))
        .respond_with(InFlight(
            Arc::clone(&current),
            Arc::clone(&max),
            json!({"formations": []}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/admin/elearning/formations/7/"))
        .respond_with(InFlight(Arc::clone(&current), Arc::clone(&max), json!({})))
        .mount(&server)
        .await;
    let user_ids: Vec<String> = (10..22).map(|id| id.to_string()).collect();
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/7/learners"))
            .set_json(json!({"userIds": user_ids})),
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["enrolled"], json!(user_ids));
    let max = max.load(Ordering::SeqCst);
    assert!((2..=5).contains(&max), "{max} requests in flight");
}

#[actix_web::test]
#[serial]
async fn mair_817_enrolment_refusals() {
    let route = "/elearning/admin/courses/{courseId}/learners";
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/formations/404/",
        refused(404),
    )
    .await;
    let unknown = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/404/learners"))
            .set_json(json!({"userIds": ["2"]})),
    )
    .await;
    assert_eq!(unknown.status, 404);
    assert_contract("POST", route, 404, &unknown.body);
    assert_eq!(requests(&server).await.len(), 1);

    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/admin/elearning/formations/7/",
        ok(json!({"modules": []})),
    )
    .await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            "^/api/v1/admin/elearning/users/",
        ))
        .respond_with(ok(json!({"formations": []})))
        .mount(&server)
        .await;
    on(
        &server,
        "POST",
        "/api/v1/admin/elearning/formations/7/",
        refused(401),
    )
    .await;
    let session = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses/7/learners"))
            .set_json(json!({"userIds": ["2", "3"]})),
    )
    .await;
    assert_eq!(session.status, 401);
    assert_contract("POST", route, 401, &session.body);

    let server = MockServer::start().await;
    let many: Vec<String> = (1..=201).map(|id| id.to_string()).collect();
    for (body, at) in [
        (Some(json!({"userIds": []})), "body.userIds"),
        (Some(json!({"userIds": many})), "body.userIds"),
        (Some(json!({"userIds": ["alice"]})), "body.userIds.0"),
        (None, "body"),
    ] {
        let request = admin(TestRequest::post().uri("/elearning/admin/courses/7/learners"));
        let request = match body {
            Some(body) => request.set_json(body),
            None => request,
        };
        let answer = send(&server, request).await;
        assert_eq!(
            (answer.status, &answer.body["error"]["details"][0]["path"]),
            (400, &json!(at))
        );
        assert_contract("POST", route, 400, &answer.body);
    }
    let user = send(
        &server,
        as_user(
            TestRequest::post().uri("/elearning/admin/courses/7/learners"),
            2,
            "User",
        )
        .set_json(json!({"userIds": ["2"]})),
    )
    .await;
    assert_eq!(user.status, 403);
    assert!(requests(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_817_unenrolling_an_agent() {
    let route = "/elearning/admin/courses/{courseId}/learners/{userId}";
    let server = MockServer::start().await;
    on(
        &server,
        "DELETE",
        "/api/v1/admin/elearning/users/2/7/",
        ResponseTemplate::new(204),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::delete().uri("/elearning/admin/courses/7/learners/2")),
    )
    .await;
    assert_eq!(
        (answer.status, &answer.body),
        (
            200,
            &json!({"removed": true, "courseId": "7", "userId": "2"})
        )
    );
    assert_contract("DELETE", route, 200, &answer.body);

    for (upstream, message) in [
        (404, "Enrolment not found."),
        (403, "This action is restricted to administrators."),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "DELETE",
            "/api/v1/admin/elearning/users/2/7/",
            refused(upstream),
        )
        .await;
        let answer = send(
            &server,
            admin(TestRequest::delete().uri("/elearning/admin/courses/7/learners/2")),
        )
        .await;
        assert_eq!(
            (answer.status, &answer.body["error"]["message"]),
            (upstream, &json!(message))
        );
        assert_contract("DELETE", route, upstream, &answer.body);
    }

    let server = MockServer::start().await;
    let invalid = send(
        &server,
        admin(TestRequest::delete().uri("/elearning/admin/courses/7/learners/0")),
    )
    .await;
    assert_eq!(
        (invalid.status, &invalid.body["error"]["details"][0]["path"]),
        (400, &json!("params.userId"))
    );
    let user = send(
        &server,
        as_user(
            TestRequest::delete().uri("/elearning/admin/courses/7/learners/2"),
            2,
            "User",
        ),
    )
    .await;
    assert_eq!(user.status, 403);
    assert!(requests(&server).await.is_empty());
}

// --- The role of the caller (MAIR-525, MAIR-529, MAIR-689) ---

#[actix_web::test]
#[serial]
async fn mair_525_the_role_claim_decides_without_calling_core() {
    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({"roles": ["admin"]})))).await;
    on(
        &server,
        "DELETE",
        "/api/v1/admin/elearning/formations/4/",
        ResponseTemplate::new(204),
    )
    .await;
    assert_eq!(
        send(
            &server,
            admin(TestRequest::delete().uri("/elearning/admin/courses/4"))
        )
        .await
        .status,
        200
    );
    let user = send(
        &server,
        as_user(
            TestRequest::delete().uri("/elearning/admin/courses/4"),
            2,
            "User",
        ),
    )
    .await;
    assert_eq!(
        (user.status, user.body),
        (
            403,
            error_body("FORBIDDEN", "This action is restricted to administrators.")
        )
    );
    assert!(calls(&server, "GET", ME).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_529_an_empty_role_or_a_roles_claim_reads_the_role_from_core() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        ME,
        ok(core_me(
            json!({"role": "Admin", "roles": ["Admin"], "is_admin": true}),
        )),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/admin/elearning/formations/4/",
        ResponseTemplate::new(204),
    )
    .await;
    let empty = TestRequest::delete()
        .uri("/elearning/admin/courses/4")
        .insert_header((header::AUTHORIZATION, bearer_with(7, &json!({"role": ""}))));
    assert_eq!(send(&server, empty).await.status, 200);
    assert_eq!(calls(&server, "GET", ME).await.len(), 1);

    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({})))).await;
    let roles_only = TestRequest::delete()
        .uri("/elearning/admin/courses/4")
        .insert_header((
            header::AUTHORIZATION,
            bearer_with(7, &json!({"roles": ["admin"]})),
        ));
    assert_eq!(send(&server, roles_only).await.status, 403);
    assert_eq!(calls(&server, "GET", ME).await.len(), 1);

    let server = MockServer::start().await;
    on(&server, "GET", ME, ok(core_me(json!({"role": "Stagiaire", "roles": ["Stagiaire"], "groups": [{"id": 1, "name": "admin"}]})))).await;
    for request in [
        TestRequest::post()
            .uri("/elearning/admin/courses")
            .set_json(simple_course()),
        TestRequest::patch()
            .uri("/elearning/admin/courses/4")
            .set_json(simple_course()),
        TestRequest::delete().uri("/elearning/admin/courses/4"),
    ] {
        let answer = send(&server, agent(request)).await;
        assert_eq!(
            (answer.status, answer.body),
            (
                403,
                error_body("FORBIDDEN", "This action is restricted to administrators.")
            )
        );
    }
    let invalid = send(
        &server,
        agent(
            TestRequest::patch()
                .uri("/elearning/admin/courses/not-a-number")
                .set_json(simple_course()),
        ),
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert_eq!(
        calls(&server, "GET", ME).await.len(),
        3,
        "validated before the role is read"
    );

    let server = MockServer::start().await;
    let offline = with_env(Some("http://127.0.0.1:1"), async {
        let service = init_service(app()).await;
        json_of(
            call_service(
                &service,
                agent(TestRequest::delete().uri("/elearning/admin/courses/4")).to_request(),
            )
            .await,
        )
        .await
    })
    .await;
    assert_eq!(offline.0, 502);
    drop(server);
}

#[actix_web::test]
#[serial]
async fn mair_1313_only_core_administrator_flag_opens_the_administration() {
    for (role, admin) in [
        ("Admin", true),
        ("admin", false),
        ("Administrateur", false),
        ("administrator", false),
        ("ROLE_ADMIN", false),
        (" role-admin ", false),
        ("Maire", false),
        ("Responsable", false),
        ("User", false),
        ("Guest", false),
        ("Stagiaire", false),
        ("Super Admin", false),
    ] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            ME,
            ok(core_me(
                json!({"role": role, "roles": [role], "is_admin": role == "Admin"}),
            )),
        )
        .await;
        on(
            &server,
            "GET",
            "/api/v1/admin/elearning/stats/",
            ok(json!({"by_service": [], "by_formation": [], "late_agents": []})),
        )
        .await;
        let answer = send(
            &server,
            agent(TestRequest::get().uri("/elearning/admin/stats")),
        )
        .await;
        assert_eq!(answer.status, if admin { 200 } else { 403 }, "{role}");
        let profile = send(&server, agent(TestRequest::get().uri("/elearning/profile"))).await;
        assert_eq!(profile.body["user"]["isAdmin"], admin, "{role}");
    }
}

#[actix_web::test]
#[serial]
async fn the_completion_patch_is_never_retried() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/12/",
        ok(json!({"files": [{"id": 29}]})),
    )
    .await;
    on(&server, "PATCH", "/api/v1/formations/4/12/", refused(503)).await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/29/complete"))
            .set_json(json!({"chapterId": "12", "completed": true})),
    )
    .await;
    assert_eq!(answer.status, 502);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/contents/{contentId}/complete",
        502,
        &answer.body,
    );
    assert_eq!(
        calls(&server, "PATCH", "/api/v1/formations/4/12/")
            .await
            .len(),
        1
    );
}

#[actix_web::test]
#[serial]
async fn an_unconfigured_e_learning_api_is_a_503() {
    let answers = with_env(None, async {
        let service = init_service(app()).await;
        let rating = call_service(
            &service,
            agent(TestRequest::post().uri("/elearning/courses/4/rating"))
                .set_json(json!({"rating": 4}))
                .to_request(),
        )
        .await;
        let training = call_service(
            &service,
            agent(TestRequest::get().uri("/elearning/training-time")).to_request(),
        )
        .await;
        (json_of(rating).await, json_of(training).await)
    })
    .await;
    let expected = (
        503,
        error_body(
            "SERVICE_UNAVAILABLE",
            "The ELEARNING_API service is not configured.",
        ),
    );
    assert_eq!(answers.0, expected);
    assert_eq!(answers.1, expected);
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/rating",
        503,
        &answers.0 .1,
    );
}

const UPLOADS: &str = "/api/v1/admin/elearning/uploads/";
const UPLOAD_KEY: &str = "formations/pdf/0f8fad5b-d9cb-469f-a165-70867728950e/Guide_RGPD.pdf";

fn upload_body() -> Value {
    json!({"type": "pdf", "fileName": " Guide RGPD.pdf ", "contentType": "application/pdf", "sizeBytes": 482_133})
}

#[actix_web::test]
#[serial]
async fn mair_1322_an_admin_signs_the_upload_of_a_course_file() {
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        UPLOADS,
        ResponseTemplate::new(201).set_body_json(json!({
            "upload_key": UPLOAD_KEY,
            "upload_url": "https://storage.test/upload?X-Amz-Signature=abc",
            "method": "PUT",
            "headers": {"Content-Type": "application/pdf", "Content-Length": "482133"},
            "expires_in_seconds": 900,
            "file_name": "Guide_RGPD.pdf",
        })),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/uploads")).set_json(upload_body()),
    )
    .await;
    assert_eq!(answer.status, 201, "{}", answer.body);
    assert_contract("POST", "/elearning/admin/uploads", 201, &answer.body);
    assert_eq!(
        answer.body,
        json!({
            "uploadKey": UPLOAD_KEY,
            "uploadUrl": "https://storage.test/upload?X-Amz-Signature=abc",
            "method": "PUT",
            "headers": {"Content-Type": "application/pdf", "Content-Length": "482133"},
            "expiresInSeconds": 900,
            "fileName": "Guide_RGPD.pdf",
        })
    );
    let sent: Value =
        serde_json::from_slice(&calls(&server, "POST", UPLOADS).await[0].body).unwrap();
    assert_eq!(
        sent,
        json!({"file_type": "pdf", "file_name": "Guide RGPD.pdf", "content_type": "application/pdf", "size_bytes": 482_133})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1322_the_upload_is_admin_only_validated_and_its_refusals_name_the_field() {
    // An agent, and invalid bodies, never reach the e-learning service.
    let server = MockServer::start().await;
    let answer = send(
        &server,
        as_user(
            TestRequest::post().uri("/elearning/admin/uploads"),
            2,
            "User",
        )
        .set_json(upload_body()),
    )
    .await;
    assert_eq!(answer.status, 403);
    assert_contract("POST", "/elearning/admin/uploads", 403, &answer.body);
    for (body, at) in [
        (
            json!({"type": "audio", "fileName": "a", "contentType": "audio/mpeg", "sizeBytes": 1}),
            "body.type",
        ),
        (
            json!({"type": "pdf", "fileName": " ", "contentType": "application/pdf", "sizeBytes": 1}),
            "body.fileName",
        ),
        (
            json!({"type": "pdf", "fileName": "a.pdf", "contentType": "application/pdf", "sizeBytes": 0}),
            "body.sizeBytes",
        ),
        (
            json!({"type": "pdf", "fileName": "a.pdf", "sizeBytes": 1}),
            "body.contentType",
        ),
    ] {
        let answer = send(
            &server,
            admin(TestRequest::post().uri("/elearning/admin/uploads")).set_json(body.clone()),
        )
        .await;
        assert_eq!(answer.status, 400, "{body}");
        assert_contract("POST", "/elearning/admin/uploads", 400, &answer.body);
        assert_eq!(answer.body["error"]["details"][0]["path"], at, "{body}");
    }
    assert!(requests(&server).await.is_empty());

    // The service's 400 names a field, its text is never relayed; 403 and 5xx are mapped.
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        UPLOADS,
        ResponseTemplate::new(400)
            .set_body_string("`size_bytes` is above the limit of a pdf (52428800 bytes)"),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/uploads")).set_json(upload_body()),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_contract("POST", "/elearning/admin/uploads", 400, &answer.body);
    assert_eq!(
        answer.body["error"]["details"],
        json!([{"path": "body.sizeBytes", "message": "Refused by the e-learning service."}])
    );
    assert!(!answer.body.to_string().contains("52428800"));
    for (upstream, expected) in [(403, 403), (502, 502)] {
        let server = MockServer::start().await;
        on(&server, "POST", UPLOADS, refused(upstream)).await;
        let answer = send(
            &server,
            admin(TestRequest::post().uri("/elearning/admin/uploads")).set_json(upload_body()),
        )
        .await;
        assert_eq!(answer.status, expected, "{upstream}");
        assert_contract("POST", "/elearning/admin/uploads", expected, &answer.body);
    }
    // An answer without its key is a 502, not a half-shaped upload.
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        UPLOADS,
        ResponseTemplate::new(201).set_body_json(json!({"upload_url": "x"})),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/uploads")).set_json(upload_body()),
    )
    .await;
    assert_eq!(answer.status, 502);
}

#[actix_web::test]
#[serial]
async fn mair_1322_a_new_pdf_or_video_is_sent_with_its_upload_key() {
    let server = MockServer::start().await;
    on(&server, "POST", FORMATIONS, ok(json!({"id": 44}))).await;
    let mut course = simple_course();
    course["details"] = json!({"title": "Cours", "description": "", "chapters": [{"id": "n", "title": "Chapitre", "contents": [
        {"id": "c1", "title": "Guide", "type": "pdf", "uploadKey": UPLOAD_KEY, "duration": "10 min"},
        {"id": "c2", "title": "Introduction", "type": "video", "uploadKey": "formations/video/1/intro.mp4"},
    ]}]});
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(course),
    )
    .await;
    assert_eq!(answer.status, 201, "{}", answer.body);
    assert_contract("POST", "/elearning/admin/courses", 201, &answer.body);
    let sent: Value =
        serde_json::from_slice(&calls(&server, "POST", FORMATIONS).await[0].body).unwrap();
    let files = &sent["modules"][0]["files"];
    assert_eq!(files[0]["file_type"], "pdf");
    assert_eq!(files[0]["upload_key"], UPLOAD_KEY);
    assert_eq!(files[0]["duration_seconds"], 600);
    assert!(files[0].get("url").is_none());
    assert_eq!(files[1]["upload_key"], "formations/video/1/intro.mp4");

    // A key on a link, or on a kept content, is refused before any call.
    let server = MockServer::start().await;
    let mut course = edited_course();
    course["details"]["chapters"] = json!([{"id": "11", "title": "Chapitre", "contents": [
        {"id": "27", "title": "Gardé", "type": "pdf", "uploadKey": UPLOAD_KEY},
        {"id": "n", "title": "Lien", "type": "link", "href": "https://example.org", "uploadKey": UPLOAD_KEY},
    ]}]);
    let answer = send(
        &server,
        admin(TestRequest::patch().uri("/elearning/admin/courses/4")).set_json(course),
    )
    .await;
    assert_eq!(answer.status, 400);
    let paths: Vec<&str> = answer.body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "body.details.chapters.0.contents.0.uploadKey",
            "body.details.chapters.0.contents.1.uploadKey",
        ]
    );
    assert!(requests(&server).await.is_empty());

    // The service's refusal of the key (file not sent, wrong type) names `uploadKey`.
    let server = MockServer::start().await;
    on(
        &server,
        "POST",
        FORMATIONS,
        ResponseTemplate::new(400)
            .set_body_string("`modules[0].files[0].upload_key`: the file was not uploaded"),
    )
    .await;
    let answer = send(
        &server,
        admin(TestRequest::post().uri("/elearning/admin/courses")).set_json(simple_course()),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_eq!(
        answer.body["error"]["details"],
        json!([{"path": "body.uploadKey", "message": "Refused by the e-learning service."}])
    );
}

#[actix_web::test]
#[serial]
async fn mair_1405_completing_a_chapter_before_the_previous_ones_answers_a_409_not_a_502() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/formations/4/12/",
        ok(json!({"files": [{"id": 29}]})),
    )
    .await;
    // The E-learning API refuses a chapter while a previous one is not completed (PreviousModulesPending).
    on(&server, "PATCH", "/api/v1/formations/4/12/", refused(409)).await;
    let answer = send(
        &server,
        agent(TestRequest::post().uri("/elearning/courses/4/contents/29/complete"))
            .set_json(json!({"chapterId": "12", "completed": true})),
    )
    .await;
    assert_eq!(
        (answer.status, &answer.body["error"]["message"]),
        (409, &json!("Complete the previous chapters first."))
    );
    assert_contract(
        "POST",
        "/elearning/courses/{courseId}/contents/{contentId}/complete",
        409,
        &answer.body,
    );
}
