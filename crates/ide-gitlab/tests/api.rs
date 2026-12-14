//! The client against a local stand-in GitLab answering with recorded gitlab.com responses.

use ide_gitlab::mock::{FIXTURE_MR, FIXTURE_PIPELINE, FIXTURE_PROJECT, FIXTURE_PROJECT_ID, MockServer};
use ide_gitlab::*;

fn client(server: &MockServer, credential: Option<Credential>) -> Client {
    Client::new(&Connection::new(&server.url, credential)).unwrap()
}

fn pat() -> Option<Credential> {
    Some(Credential::Token { token: "glpat-test".into() })
}

#[tokio::test]
async fn a_token_account_reads_the_user_and_scopes() {
    let s = MockServer::with_fixtures().await;
    let c = client(&s, pat());
    let user = c.current_user().await.unwrap();
    assert_eq!((user.username.as_str(), user.name.as_str()), ("user1", "User 1"));
    assert_eq!(c.token_scopes().await.unwrap(), ["api", "read_user"]);
    let sent = s.requests_to("GET", "/api/v4/user");
    assert_eq!(sent[0].header("PRIVATE-TOKEN"), Some("glpat-test"));
}

#[tokio::test]
async fn an_oauth_account_sends_a_bearer_token_and_reads_scopes_from_token_info() {
    let s = MockServer::start().await;
    s.on("GET", "/api/v4/personal_access_tokens/self", 401, r#"{"message":"401 Unauthorized"}"#);
    s.on("GET", "/oauth/token/info", 200, r#"{"resource_owner_id":1,"scope":["api","read_user"],"expires_in":7000}"#);
    let c = client(&s, Some(Credential::OAuth { access_token: "oa".into(), refresh_token: None, expires_at: None }));
    assert_eq!(c.token_scopes().await.unwrap(), ["api", "read_user"]);
    assert_eq!(s.requests_to("GET", "/oauth/token/info")[0].header("authorization"), Some("Bearer oa"));
}

#[tokio::test]
async fn an_invalid_token_is_a_readable_permission_error() {
    let s = MockServer::start().await;
    s.on("GET", "/api/v4/user", 401, r#"{"message":"401 Unauthorized"}"#);
    let err = client(&s, pat()).current_user().await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::PermissionDenied);
    assert!(err.message.contains("401"), "{}", err.message);
}

#[tokio::test]
async fn lists_follow_next_page_headers_up_to_the_limit() {
    let s = MockServer::start().await;
    let project = |i: u32| format!(r#"{{"id":{i},"path_with_namespace":"g/p{i}"}}"#);
    s.on_with_headers(
        "GET",
        "/api/v4/projects?order_by=last_activity_at&archived=false&simple=true&owned=true&page=1&per_page=3",
        200,
        &[("X-Next-Page", "2")],
        &format!("[{},{}]", project(1), project(2)),
    );
    s.on_with_headers(
        "GET",
        "/api/v4/projects?order_by=last_activity_at&archived=false&simple=true&owned=true&page=2&per_page=3",
        200,
        &[("X-Next-Page", "3")],
        &format!("[{},{}]", project(3), project(4)),
    );
    let q = ProjectQuery { filter: ProjectFilter::Owned, search: String::new(), limit: 3 };
    let got = client(&s, pat()).projects(&q).await.unwrap();
    assert_eq!(got.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(s.requests_to("GET", "/api/v4/projects").len(), 2, "no third page after the limit");
}

#[tokio::test]
async fn merge_request_details_parse_from_the_recorded_answers() {
    let s = MockServer::with_fixtures().await;
    let c = client(&s, pat());
    let list = c.merge_requests(FIXTURE_PROJECT, &MrQuery { limit: 20, ..Default::default() }).await.unwrap();
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|m| m.state == "opened" && !m.labels.is_empty()));
    let sent = &s.requests_to("GET", &format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/merge_requests"))[0];
    assert!(sent.target.contains("state=opened"), "{}", sent.target);

    let mr = c.merge_request(FIXTURE_PROJECT, FIXTURE_MR).await.unwrap();
    assert_eq!(mr.iid, FIXTURE_MR);
    assert_eq!(mr.head_pipeline.as_ref().unwrap().status, "failed");
    assert_eq!(mr.diff_refs.as_ref().unwrap().head_sha, "a3956cf466caf0a5e076de2d166e1bd4925951c1");
    let files = c.mr_diffs(FIXTURE_PROJECT, FIXTURE_MR).await.unwrap();
    assert!(files.iter().any(|f| f.new_path == "network/gitlab.go" && f.diff.starts_with("@@")));
    assert!(!c.mr_commits(FIXTURE_PROJECT, FIXTURE_MR).await.unwrap().is_empty());
    let approvals = c.approvals(FIXTURE_PROJECT, FIXTURE_MR).await.unwrap();
    assert_eq!((approvals.approvals_left, approvals.approved_by.len()), (1, 1));

    let threads = c.mr_discussions(FIXTURE_PROJECT, FIXTURE_MR).await.unwrap();
    let inline: Vec<_> = threads.iter().filter(|d| d.position().is_some()).collect();
    assert_eq!(inline.len(), 2);
    assert_eq!(inline[0].notes.len(), 2);
    assert!(!inline[0].resolved() && inline[1].resolved());
    assert_eq!(parse_suggestions(&inline[0].notes[0].body).len(), 1);
    assert!(threads[0].is_system());
}

#[tokio::test]
async fn older_servers_without_diffs_fall_back_to_changes() {
    let s = MockServer::start().await;
    let mr = "/api/v4/projects/g%2Fp/merge_requests/1";
    s.on("GET", &format!("{mr}/changes"), 200, r#"{"changes":[{"old_path":"a","new_path":"a","diff":"@@ -1 +1 @@"}]}"#);
    let files = client(&s, pat()).mr_diffs("g/p", 1).await.unwrap();
    assert_eq!(files[0].new_path, "a");
}

#[tokio::test]
async fn review_writes_send_what_the_api_expects() {
    let s = MockServer::start().await;
    let mr = "/api/v4/projects/g%2Fp/merge_requests/7";
    s.on("POST", &format!("{mr}/discussions"), 201, r#"{"id":"d1","notes":[{"id":1,"body":"x"}]}"#);
    s.on("POST", &format!("{mr}/discussions/d1/notes"), 201, r#"{"id":2,"body":"reply"}"#);
    s.on(
        "PUT",
        &format!("{mr}/discussions/d1"),
        200,
        r#"{"id":"d1","notes":[{"id":1,"body":"x","resolvable":true,"resolved":true}]}"#,
    );
    s.on("POST", &format!("{mr}/approve"), 201, "{}");
    s.on("POST", &format!("{mr}/unapprove"), 201, "{}");
    s.on("PUT", &format!("{mr}/merge"), 200, r#"{"id":1,"iid":7,"project_id":1,"title":"t","state":"opened","source_branch":"f","target_branch":"main","merge_when_pipeline_succeeds":true}"#);
    s.on("PUT", mr, 200, r#"{"id":1,"iid":7,"project_id":1,"title":"Draft: t","state":"opened","source_branch":"f","target_branch":"main","draft":true}"#);
    let c = client(&s, pat());
    let position = Position {
        base_sha: "b".into(),
        start_sha: "s".into(),
        head_sha: "h".into(),
        position_type: "text".into(),
        old_path: Some("a.rs".into()),
        new_path: Some("a.rs".into()),
        old_line: None,
        new_line: Some(3),
    };
    let d = c.create_discussion("g/p", 7, "Inline", Some(&position)).await.unwrap();
    c.reply("g/p", 7, &d.id, "reply").await.unwrap();
    assert!(c.resolve("g/p", 7, "d1", true).await.unwrap().resolved());
    c.approve("g/p", 7, Some("h")).await.unwrap();
    c.unapprove("g/p", 7).await.unwrap();
    let merged = c
        .merge(
            "g/p",
            7,
            &MergeOptions {
                squash: true,
                remove_source_branch: true,
                when_pipeline_succeeds: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(merged.merge_when_pipeline_succeeds);
    assert!(c.set_draft("g/p", 7, "t", true).await.unwrap().draft);
    assert!(c.create_discussion("g/p", 7, "  ", None).await.is_err(), "an empty comment is refused locally");

    let body = |method: &str, path: &str| s.requests_to(method, path)[0].json();
    let created = body("POST", &format!("{mr}/discussions"));
    assert_eq!(created["position"]["new_line"], 3);
    assert_eq!(created["position"]["position_type"], "text");
    assert_eq!(body("POST", &format!("{mr}/discussions/d1/notes"))["body"], "reply");
    assert_eq!(body("PUT", &format!("{mr}/discussions/d1"))["resolved"], true);
    assert_eq!(body("POST", &format!("{mr}/approve"))["sha"], "h");
    let merge = body("PUT", &format!("{mr}/merge"));
    assert_eq!((merge["squash"].clone(), merge["should_remove_source_branch"].clone()), (true.into(), true.into()));
    assert_eq!(merge["merge_when_pipeline_succeeds"], true);
    assert_eq!(s.requests_to("PUT", mr).last().unwrap().json()["title"], "Draft: t");
}

#[tokio::test]
async fn creating_a_merge_request_sends_its_form() {
    let s = MockServer::start().await;
    s.on("POST", "/api/v4/projects/g%2Fp/merge_requests", 201, r#"{"id":1,"iid":9,"project_id":1,"title":"Add x","state":"opened","source_branch":"feat","target_branch":"main","web_url":"https://gl/g/p/-/merge_requests/9"}"#);
    let req = CreateMergeRequest {
        source_branch: "feat".into(),
        target_branch: "main".into(),
        title: "Add x".into(),
        description: "Body".into(),
        assignee_ids: vec![5],
        reviewer_ids: vec![6, 7],
        labels: vec!["a".into(), "b".into()],
        draft: false,
        remove_source_branch: true,
    };
    let c = client(&s, pat());
    assert_eq!(c.create_merge_request("g/p", &req).await.unwrap().iid, 9);
    let sent = s.requests_to("POST", "/api/v4/projects/g%2Fp/merge_requests")[0].json();
    assert_eq!(sent["reviewer_ids"], serde_json::json!([6, 7]));
    assert_eq!(sent["labels"], "a,b");
    assert_eq!(sent["remove_source_branch"], true);
    let same = CreateMergeRequest { target_branch: "feat".into(), ..req };
    assert!(c.create_merge_request("g/p", &same).await.is_err());
}

#[tokio::test]
async fn pipelines_jobs_and_logs_parse_and_actions_post() {
    let s = MockServer::with_fixtures().await;
    let p = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}");
    s.on(
        "POST",
        &format!("{p}/jobs/18712775489/retry"),
        201,
        r#"{"id":18800000000,"status":"pending","name":"windows 1809 unit tests 2/2","stage":"test"}"#,
    );
    s.on("POST", &format!("{p}/pipelines/{FIXTURE_PIPELINE}/cancel"), 200, r#"{"id":3163635291,"status":"canceled"}"#);
    s.on("POST", &format!("{p}/jobs/5/play"), 200, r#"{"id":5,"status":"pending","name":"deploy","stage":"deploy"}"#);
    let c = client(&s, pat());
    let pipelines = c.pipelines(FIXTURE_PROJECT, Some("main"), 4).await.unwrap();
    assert!(pipelines.iter().any(|p| p.status == "running"));
    assert!(s.requests_to("GET", &format!("{p}/pipelines"))[0].target.contains("ref=main"));
    let jobs = c.pipeline_jobs(FIXTURE_PROJECT, FIXTURE_PIPELINE).await.unwrap();
    assert!(jobs.iter().any(|j| j.status == "skipped" && j.allow_failure));
    let log = c.job_trace(FIXTURE_PROJECT, 18712775489).await.unwrap();
    assert!(parse_trace(&log).iter().any(|l| l.text().contains("--- FAIL")));
    let retried = c.retry_job(FIXTURE_PROJECT, 18712775489).await.unwrap();
    assert!(retried.is_active());
    assert_eq!(c.cancel_pipeline(FIXTURE_PROJECT, FIXTURE_PIPELINE).await.unwrap().status, "canceled");
    assert_eq!(c.play_job(FIXTURE_PROJECT, 5).await.unwrap().status, "pending");
}

#[tokio::test]
async fn commit_pipelines_come_from_one_graphql_request() {
    let s = MockServer::with_fixtures().await;
    let shas: Vec<String> = [
        "013c5ba69f6ae4cf692682cbe74fba8de6092f68",
        "3b20b6dbcb79b3314b9c620e2de3b07b57c45714",
        "6984936a1f298fe17cd7cacb59ccfeeb81e90a05",
        "0000000000000000000000000000000000000000",
    ]
    .map(String::from)
    .to_vec();
    let got = client(&s, pat()).commit_pipelines(FIXTURE_PROJECT, &shas).await.unwrap();
    let status: Vec<Option<&str>> = got.iter().map(|p| p.as_ref().map(|p| p.status.as_str())).collect();
    assert_eq!(status, [Some("failed"), Some("running"), Some("success"), None]);
    let failed = got[0].as_ref().unwrap();
    assert!(failed.web_url.ends_with("/gitlab-org/gitlab-runner/-/pipelines/3163635291"));
    assert!(failed.stages.contains(&("test".into(), "failed".into())));
    let sent = s.requests_to("POST", "/api/graphql");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].json()["variables"]["path"], FIXTURE_PROJECT);
}

#[tokio::test]
async fn a_taken_project_name_is_refused_with_the_servers_reason() {
    let s = MockServer::start().await;
    s.on(
        "POST",
        "/api/v4/projects",
        400,
        r#"{"message":{"name":["has already been taken"],"path":["has already been taken"]}}"#,
    );
    let req = CreateProject {
        name: "My App".into(),
        namespace_id: Some(12),
        visibility: "private".into(),
        description: String::new(),
    };
    let err = client(&s, pat()).create_project(&req).await.unwrap_err();
    assert!(err.message.contains("name has already been taken"), "{}", err.message);
    let sent = s.requests_to("POST", "/api/v4/projects")[0].json();
    assert_eq!(
        (sent["path"].as_str(), sent["namespace_id"].as_u64(), sent["visibility"].as_str()),
        (Some("my-app"), Some(12), Some("private"))
    );
}

#[tokio::test]
async fn snippets_post_their_files_and_visibility() {
    let s = MockServer::start().await;
    s.on(
        "POST",
        "/api/v4/projects/g%2Fp/snippets",
        201,
        r#"{"id":3,"title":"t","web_url":"https://gl/g/p/-/snippets/3","visibility":"private"}"#,
    );
    s.on(
        "POST",
        "/api/v4/snippets",
        201,
        r#"{"id":4,"title":"t","web_url":"https://gl/-/snippets/4","visibility":"public"}"#,
    );
    let c = client(&s, pat());
    let files = [SnippetFile { file_path: "a.rs".into(), content: "fn a() {}\n".into() }];
    assert_eq!(
        c.create_snippet(Some("g/p"), "t", "private", &files).await.unwrap().web_url,
        "https://gl/g/p/-/snippets/3"
    );
    assert_eq!(c.create_snippet(None, "t", "public", &files).await.unwrap().id, 4);
    let sent = s.requests_to("POST", "/api/v4/projects/g%2Fp/snippets")[0].json();
    assert_eq!(sent["visibility"], "private");
    assert_eq!(sent["files"][0]["file_path"], "a.rs");
    assert!(c.create_snippet(None, "t", "public", &[]).await.is_err());
}

#[tokio::test]
async fn oauth_codes_are_exchanged_and_refreshed_with_pkce() {
    let s = MockServer::start().await;
    s.on(
        "POST",
        "/oauth/token",
        200,
        r#"{"access_token":"at","token_type":"Bearer","expires_in":7200,"refresh_token":"rt","created_at":1000}"#,
    );
    let c = oauth::exchange(&s.url, None, "app", "code1", "verifier1", &oauth::redirect_uri(47291)).await.unwrap();
    assert_eq!(
        c,
        Credential::OAuth { access_token: "at".into(), refresh_token: Some("rt".into()), expires_at: Some(8200) }
    );
    let form = &s.requests_to("POST", "/oauth/token")[0].body;
    for part in ["grant_type=authorization_code", "code=code1", "code_verifier=verifier1", "client_id=app"] {
        assert!(form.contains(part), "{form}");
    }
    oauth::refresh(&s.url, None, "app", "rt").await.unwrap();
    assert!(s.requests_to("POST", "/oauth/token")[1].body.contains("grant_type=refresh_token"));
}

#[tokio::test]
async fn the_loopback_server_hands_back_the_code() {
    let loopback = oauth::Loopback::bind(0).await.unwrap();
    let port = loopback.port();
    let cancel = ide_core::CancellationToken::new();
    let waiting = tokio::spawn(async move { loopback.code("st", &cancel).await });
    let get = |path: &'static str| async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).await.unwrap();
        answer
    };
    assert!(get("/favicon.ico").await.starts_with("HTTP/1.1 404"));
    assert!(get("/callback?code=c0de&state=st").await.contains("Signed in to GitLab"));
    assert_eq!(waiting.await.unwrap().unwrap(), "c0de");
}

/// Against a real instance: `GITLAB_TEST_TOKEN` (and optionally `GITLAB_TEST_SERVER`).
#[tokio::test]
#[ignore = "needs GITLAB_TEST_TOKEN"]
async fn a_real_instance_answers() {
    let Ok(token) = std::env::var("GITLAB_TEST_TOKEN") else { return };
    let server = std::env::var("GITLAB_TEST_SERVER").unwrap_or_else(|_| GITLAB_COM.into());
    let c = Client::new(&Connection::new(&server, Some(Credential::Token { token }))).unwrap();
    let user = c.current_user().await.unwrap();
    assert!(!user.username.is_empty());
    let projects = c.projects(&ProjectQuery { limit: 5, ..Default::default() }).await.unwrap();
    println!("{} sees {} projects", user.username, projects.len());
}

#[tokio::test]
async fn the_token_never_follows_a_redirect_to_another_origin() {
    let elsewhere = MockServer::start().await;
    elsewhere.on("GET", "/avatar.png", 200, "png");
    elsewhere.on("GET", "/api/v4/user", 200, r#"{"id":1,"username":"u","name":"U"}"#);
    let s = MockServer::start().await;
    let to = |path: &str| format!("{}{path}", elsewhere.url);
    s.on_with_headers("GET", "/uploads/avatar.png", 302, &[("Location", &to("/avatar.png"))], "");
    s.on_with_headers("GET", "/api/v4/user", 302, &[("Location", &to("/api/v4/user"))], "");
    let c = client(&s, pat());
    let bytes = c.fetch_bytes(&format!("{}/uploads/avatar.png", s.url)).await.unwrap();
    assert_eq!(bytes, b"png");
    assert!(c.current_user().await.is_err());
    assert_eq!(s.requests_to("GET", "/uploads")[0].header("PRIVATE-TOKEN"), Some("glpat-test"));
    let seen = elsewhere.requests();
    assert!(!seen.is_empty() && seen.iter().all(|r| r.header("PRIVATE-TOKEN").is_none()), "{seen:?}");
}
