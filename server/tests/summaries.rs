mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use tributary::db;
use tributary::sources::{
    EventAttachment, EventResponse, EventTime, SourceEvent, SourceItem, SummarizableString,
    references,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn reply(content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }],
    }))
}

async fn setup(llm: &MockServer) -> TestApp {
    let app = start_with(
        &format!(
            "[polling]\nactive = \"1h\"\nidle = \"1h\"\n\
             [summaries]\nurl = \"{}/v1\"\nmodel = \"test-model\"\n",
            llm.uri()
        ),
        db::connect_in_memory().await.unwrap(),
    )
    .await;
    app.add_context("work").await;
    app.add_source("a", "work").await;
    app
}

fn referring(id: &str) -> SourceItem {
    SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, 1, None)
    }
}

/// The context's group with `count` items, once the condition holds for it.
async fn wait_for_group(app: &TestApp, count: usize, condition: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let groups = app.get("/api/contexts/work/items").await;
        let group = groups
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["items"].as_array().unwrap().len() == count)
            .cloned();
        if let Some(group) = group.filter(|g| condition(g)) {
            return group;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn requests(llm: &MockServer) -> Vec<Value> {
    llm.received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.body_json().unwrap())
        .collect()
}

#[tokio::test]
async fn groups_of_several_items_are_summarized_when_their_items_change() {
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("\"Fix the crash.\"\nIt's about a crash."))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    let bug = |context: &str| SourceItem {
        context: Some(context.to_string()),
        ..referring("bug")
    };
    app.source("a").set_items(vec![
        referring("patch"),
        bug("The user is assigned to work on bug 1."),
        item("other", 1, None),
    ]);
    app.refresh("work").await;

    let group = wait_for_group(&app, 2, |g| !g["summary"].is_null()).await;
    assert_eq!(group["summary"], "Fix the crash");
    let sent = requests(&llm).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "test-model");
    // Items are described by their context, or without one by their kind
    // and title.
    let prompt = sent[0]["messages"][1]["content"].as_str().unwrap();
    assert!(
        prompt.contains("- The user is assigned to work on bug 1.\n"),
        "{prompt}"
    );
    assert!(prompt.contains("- [task] Item patch\n"), "{prompt}");
    // A group of one isn't summarized.
    let lone = wait_for_group(&app, 1, |_| true).await;
    assert_eq!(lone["summary"], Value::Null);

    // A title the user gives it doesn't replace the summary.
    let group_id = group["id"].as_i64().unwrap();
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group_id}/title"),
            Some(json!({ "title": "Mine" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Renaming an item without a context makes it again, as the model is
    // told its title.
    let mut renamed = referring("patch");
    renamed.title = "Renamed".into();
    app.source("a").set_items(vec![
        renamed.clone(),
        bug("The user is assigned to work on bug 1."),
        item("other", 1, None),
    ]);
    app.refresh("work").await;
    wait_for_requests(&llm, 2).await;
    let sent = requests(&llm).await;
    let prompt = sent[1]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("[task] Renamed"), "{prompt}");

    // So does adding an item.
    app.source("a").set_items(vec![
        renamed.clone(),
        bug("The user is assigned to work on bug 1."),
        referring("more"),
        item("other", 1, None),
    ]);
    app.refresh("work").await;
    let group = wait_for_group(&app, 3, |_| true).await;
    assert_eq!(group["title"], "Mine");
    wait_for_requests(&llm, 3).await;
    let sent = requests(&llm).await;
    let prompt = sent[2]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("[task] Item more"), "{prompt}");

    // And a change to an item's context.
    let with_context = |context: &str| {
        vec![
            renamed.clone(),
            bug(context),
            referring("more"),
            item("other", 1, None),
        ]
    };
    app.source("a").set_items(with_context(
        "The user has to answer a needinfo request on bug 1.",
    ));
    app.refresh("work").await;
    wait_for_requests(&llm, 4).await;
    let sent = requests(&llm).await;
    let prompt = sent[3]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("needinfo request on bug 1"), "{prompt}");

    // Going back to what the model was asked before uses what it wrote,
    // so the next request is for the change after.
    app.source("a")
        .set_items(with_context("The user is assigned to work on bug 1."));
    app.refresh("work").await;
    app.source("a")
        .set_items(with_context("The user reviews bug 1."));
    app.refresh("work").await;
    wait_for_requests(&llm, 5).await;
    let sent = requests(&llm).await;
    assert_eq!(sent.len(), 5);
    let prompt = sent[4]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("The user reviews bug 1."), "{prompt}");
}

/// Waits until the model has been asked `count` times.
async fn wait_for_requests(llm: &MockServer, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while requests(llm).await.len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_model_isnt_told_the_users_names_for_items() {
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("Written"))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    let message = |text: &str| SourceItem {
        title: SummarizableString::summarize(text, "Hi all"),
        ..referring("message")
    };
    app.source("a")
        .set_items(vec![message("Hi all\nPlease review")]);
    app.refresh("work").await;
    let group = wait_for_group(&app, 1, |g| g["items"][0]["title"] == "Written").await;
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{}/title", group["id"]),
            Some(json!({ "title": "Mine" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let group = wait_for_group(&app, 1, |_| true).await;
    assert_eq!(group["items"][0]["title"], "Mine");
    assert_eq!(group["items"][0]["source_title"], "Written");

    // The only other request is for the group it's in once another joins.
    app.source("a")
        .set_items(vec![message("Hi all\nPlease review"), referring("patch")]);
    app.refresh("work").await;
    let group = wait_for_group(&app, 2, |g| g["summary"] == "Written").await;
    assert_eq!(group["title"], Value::Null);
    let sent = requests(&llm).await;
    assert_eq!(sent.len(), 2);
    let prompt = sent[1]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("- [task] Written\n"), "{prompt}");
    assert!(!prompt.contains("Mine"), "{prompt}");
}

#[tokio::test]
async fn failed_summaries_are_tried_again() {
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&llm)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("Land the fix"))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    app.source("a")
        .set_items(vec![referring("patch"), referring("bug")]);
    app.refresh("work").await;

    tokio::time::timeout(Duration::from_secs(5), async {
        while requests(&llm).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // The next event tries again. Only fetches that change something send
    // one.
    app.source("a").set_items(vec![
        referring("patch"),
        referring("bug"),
        item("other", 1, None),
    ]);
    app.refresh("work").await;
    let group = wait_for_group(&app, 2, |g| !g["summary"].is_null()).await;
    assert_eq!(group["summary"], "Land the fix");
}

#[tokio::test]
async fn items_titles_and_descriptions_are_summarized() {
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("\"Review the plan.\""))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    let message = |text: &str| SourceItem {
        title: SummarizableString::summarize(text, "Hi all"),
        description: Some("#general · from Alice".into()),
        ..item("message", 1, None)
    };
    app.source("a")
        .set_items(vec![message("Hi all\nPlease review the plan")]);
    app.refresh("work").await;

    let group = wait_for_group(&app, 1, |g| g["items"][0]["title"] == "Review the plan").await;
    // The description didn't need summarizing.
    assert_eq!(group["items"][0]["description"], "#general · from Alice");
    let sent = requests(&llm).await;
    assert_eq!(sent.len(), 1);
    let system = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Reply with only a title"), "{system}");
    // The model gets the item's source type, kind and original text.
    assert_eq!(
        sent[0]["messages"][1]["content"],
        "Source: test\nKind: task\nTitle: Hi all\nPlease review the plan\n\
         Description: #general · from Alice\n"
    );

    // Refetching the same text doesn't ask again, and keeps the title.
    app.refresh("work").await;
    let group = wait_for_group(&app, 1, |_| true).await;
    assert_eq!(group["items"][0]["title"], "Review the plan");
    assert_eq!(requests(&llm).await.len(), 1);

    // Changed text does.
    app.source("a")
        .set_items(vec![message("Hi all\nPlease merge the plan")]);
    app.refresh("work").await;
    wait_for_requests(&llm, 2).await;
    let sent = requests(&llm).await;
    let prompt = sent[1]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("Please merge the plan"), "{prompt}");
}

/// The examples the model is shown before a link's snippet, as messages.
const LINK_EXAMPLES: [(&str, &str); 8] = [
    ("Agenda: [THIS LINK]", "Agenda"),
    (
        "Please read the design proposal [THIS LINK] before we meet, and add comments.",
        "Design proposal",
    ),
    ("See you all there!\n[THIS LINK]", "none"),
    (
        "To sign up for the workshop, click here [THIS LINK].",
        "Workshop signup",
    ),
    ("Also [THIS LINK]", "none"),
    (
        "Open bugs (last 30 days, P1 only): [THIS LINK]",
        "Open P1 bugs",
    ),
    ("[THIS LINK]", "none"),
    (
        "and the recording is at [THIS LINK] for anyone who missed it",
        "Recording",
    ),
];

/// A link label request's snippet: its last message, if it's one.
fn snippet(request: &Value) -> Option<String> {
    let messages = request["messages"].as_array()?;
    let system = messages[0]["content"].as_str()?;
    if !system.starts_with("You name links") {
        return None;
    }
    Some(messages.last()?["content"].as_str()?.to_string())
}

/// Mocks the model labelling links: `labels` maps a snippet to the label it
/// writes, and any other snippet gets `None`, the model's word for links the
/// text doesn't explain.
async fn mock_labels(llm: &MockServer, labels: &[(&str, &str)]) {
    for (text, label) in labels {
        let text = text.to_string();
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(move |request: &wiremock::Request| {
                request
                    .body_json::<Value>()
                    .ok()
                    .and_then(|body| snippet(&body))
                    .is_some_and(|snippet| snippet == text)
            })
            .respond_with(reply(label))
            .with_priority(1)
            .mount(llm)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("None."))
        .mount(llm)
        .await;
}

/// The snippets the model was asked to label links in.
async fn asked_links(llm: &MockServer) -> Vec<String> {
    requests(llm).await.iter().filter_map(snippet).collect()
}

/// The references of a context's first item, once the condition holds for
/// them.
async fn wait_for_references(app: &TestApp, condition: impl Fn(&Value) -> bool) -> Value {
    let group = wait_for_group(app, 1, |g| condition(&g["items"][0]["references"])).await;
    group["items"][0]["references"].clone()
}

async fn label_count(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM link_labels")
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

fn with_links(id: &str, text: &str, references: Vec<references::Reference>) -> SourceItem {
    SourceItem {
        links_text: Some(text.to_string()),
        references,
        ..item(id, 1, None)
    }
}

#[tokio::test]
async fn links_are_labelled_from_their_text() {
    let llm = MockServer::start().await;
    mock_labels(
        &llm,
        &[
            ("Fill in this [THIS LINK]", "Offsite signup form"),
            ("Slides: [THIS LINK]", "Kickoff slides"),
            ("and the empty one [THIS LINK]", ""),
        ],
    )
    .await;
    let app = setup(&llm).await;
    let form = references::web("https://example.com/form").unwrap();
    let plain = references::web("https://example.com/plain").unwrap();
    let empty = references::web("https://example.com/empty").unwrap();
    let task = with_links(
        "task",
        "Fill in <a href=\"https://example.com/form\">this</a> by Friday, \
         see https://example.com/plain and https://bugzil.la/1, and \
         https://example.com/form#again, and the empty one https://example.com/empty",
        vec![
            form.clone(),
            plain.clone(),
            references::bugzilla(1),
            empty.clone(),
        ],
    );
    let slides = references::web("https://example.com/slides").unwrap();
    let event = SourceEvent {
        links_text: Some("Slides: https://example.com/slides".to_string()),
        references: vec![slides.clone()],
        ..event("kickoff")
    };
    app.source("a").set_items(vec![task.clone()]);
    app.source("a").set_events(vec![event.clone()]);
    app.refresh("work").await;

    let refs = wait_for_references(&app, |r| r[0]["label"] == "Offsite signup form").await;
    // The model said "none" for this one, nothing for the last, and known
    // links aren't asked about.
    assert_eq!(refs[1]["label"], Value::Null);
    assert_eq!(refs[1]["name"], "example.com");
    assert_eq!(refs[2]["label"], Value::Null);
    assert_eq!(refs[3]["label"], Value::Null);
    let agenda = app.get("/api/contexts/work/agenda").await;
    assert_eq!(agenda[0]["references"][0]["label"], "Kickoff slides");
    // Events first, and each link once, by the text around where it's
    // first written. They're asked about one at a time, so the last may
    // not have been yet.
    eventually(async || asked_links(&llm).await.len() >= 4).await;
    assert_eq!(
        asked_links(&llm).await,
        [
            "Slides: [THIS LINK]",
            "Fill in this [THIS LINK]",
            "by Friday, see [THIS LINK]",
            "and the empty one [THIS LINK]"
        ]
    );
    // The instructions, the examples, then the snippet.
    let sent = requests(&llm).await;
    let system = sent[1]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("five words at most"), "{system}");
    let mut messages = vec![sent[1]["messages"][0].clone()];
    for (example, reply) in LINK_EXAMPLES {
        messages.push(json!({ "role": "user", "content": example }));
        messages.push(json!({ "role": "assistant", "content": reply }));
    }
    messages.push(json!({ "role": "user", "content": "Fill in this [THIS LINK]" }));
    assert_eq!(sent[1]["messages"], Value::Array(messages));

    // A fetch storing the item again keeps its labels, without asking again.
    app.source("a").set_items(vec![
        SourceItem {
            modified: time(2),
            ..task.clone()
        },
        with_links(
            "only-links",
            "https://example.com/only",
            vec![references::web("https://example.com/only").unwrap()],
        ),
    ]);
    app.refresh("work").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let refs = wait_for_references(&app, |_| true).await;
    assert_eq!(refs[0]["label"], "Offsite signup form");
    // Links with no words around them aren't asked about.
    assert_eq!(asked_links(&llm).await.len(), 4);

    // Labels go with their owners.
    app.source("a").set_items(Vec::new());
    app.source("a").set_events(Vec::new());
    app.refresh("work").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while label_count(&app).await > 0 {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// An event happening now.
fn event(id: &str) -> SourceEvent {
    let now = chrono::Utc::now();
    SourceEvent {
        id: id.to_string(),
        title: format!("Event {id}"),
        url: format!("https://calendar.example/{id}"),
        link: None,
        color: None,
        ical_uid: None,
        conference_url: None,
        recurring: false,
        series_id: None,
        response: EventResponse::Accepted,
        references: Vec::new(),
        links_text: None,
        attachments: Default::default(),
        time: EventTime::Timed {
            start: now - chrono::Duration::hours(1),
            end: now + chrono::Duration::hours(1),
        },
    }
}

#[tokio::test]
async fn only_drive_files_no_account_can_see_are_labelled() {
    let llm = MockServer::start().await;
    let seen = "1SeenAbCdEfGhIjKlMnOpQrSt";
    let unseen = "1UnseenAbCdEfGhIjKlMnOpQr";
    let unseen_link = format!("https://docs.google.com/document/d/{unseen}/edit?usp=sharing");
    mock_labels(
        &llm,
        &[("and the budget sheet [THIS LINK]", "Budget sheet")],
    )
    .await;
    let app = setup(&llm).await;
    let file = db::DriveFile {
        name: "Plans".to_string(),
        url: None,
        icon: None,
    };
    db::save_drive_file(&app.pool, seen, Some(&file), chrono::Utc::now())
        .await
        .unwrap();
    db::save_drive_file(&app.pool, unseen, None, chrono::Utc::now())
        .await
        .unwrap();
    app.source("a").set_items(vec![with_links(
        "task",
        &format!(
            "Read https://docs.google.com/document/d/{seen}/edit and the budget sheet \
             {unseen_link}."
        ),
        vec![
            references::google_drive(seen),
            references::google_drive(unseen),
        ],
    )]);
    app.refresh("work").await;

    let refs = wait_for_references(&app, |r| r[1]["label"] == "Budget sheet").await;
    assert_eq!(refs[1]["name"], "Google Drive file");
    assert_eq!(refs[0]["name"], "Plans");
    assert_eq!(refs[0]["label"], Value::Null);
    assert_eq!(
        asked_links(&llm).await,
        ["and the budget sheet [THIS LINK]"]
    );
}

#[tokio::test]
async fn short_links_are_asked_about_as_written() {
    let llm = MockServer::start().await;
    mock_labels(&llm, &[("Sign up at [THIS LINK]", "Offsite signup")]).await;
    let app = setup(&llm).await;
    let target = "https://docs.google.com/forms/d/e/1FAIpQLSf/viewform";
    db::save_short_link(
        &app.pool,
        "https://forms.gle/abc",
        Some(target),
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    // As stored, the short link resolved.
    app.source("a").set_items(vec![with_links(
        "task",
        "Sign up at https://forms.gle/abc",
        vec![references::web(target).unwrap()],
    )]);
    app.refresh("work").await;

    let refs = wait_for_references(&app, |r| r[0]["label"] == "Offsite signup").await;
    assert_eq!(refs[0]["name"], "Google Form");
    assert_eq!(asked_links(&llm).await, ["Sign up at [THIS LINK]"]);
}

/// Waits until `count` labels are stored.
async fn wait_for_labels(app: &TestApp, count: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while label_count(app).await != count {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The context's agenda, once the condition holds for it.
async fn wait_for_agenda(app: &TestApp, condition: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let agenda = app.get("/api/contexts/work/agenda").await;
        if condition(&agenda) {
            return agenda;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn labels_go_when_the_text_stops_explaining_or_the_link_gets_a_name() {
    let llm = MockServer::start().await;
    // Only the first text says what its links are.
    mock_labels(
        &llm,
        &[
            ("Fill in the form [THIS LINK]", "Offsite signup"),
            ("and the doc [THIS LINK]", "Offsite signup"),
        ],
    )
    .await;
    let app = setup(&llm).await;
    let unseen = "1UnseenAbCdEfGhIjKlMnOpQr";
    let unseen_link = format!("https://docs.google.com/document/d/{unseen}/edit");
    db::save_drive_file(&app.pool, unseen, None, chrono::Utc::now())
        .await
        .unwrap();
    let references = vec![
        references::web("https://example.com/form").unwrap(),
        references::google_drive(unseen),
    ];
    app.source("a").set_items(vec![with_links(
        "task",
        &format!("Fill in the form https://example.com/form and the doc {unseen_link}"),
        references.clone(),
    )]);
    app.refresh("work").await;
    let labelled = |r: &Value| r[0]["label"] == "Offsite signup" && r[1]["label"] == r[0]["label"];
    wait_for_references(&app, labelled).await;
    assert_eq!(label_count(&app).await, 2);

    // The model now says "none" for the form, and the file was found.
    let file = db::DriveFile {
        name: "Plans".to_string(),
        url: None,
        icon: None,
    };
    db::save_drive_file(&app.pool, unseen, Some(&file), chrono::Utc::now())
        .await
        .unwrap();
    app.source("a").set_items(vec![with_links(
        "task",
        &format!("See https://example.com/form and {unseen_link}"),
        references,
    )]);
    app.refresh("work").await;
    wait_for_labels(&app, 0).await;
    let refs = wait_for_references(&app, |r| r[0]["label"].is_null()).await;
    assert_eq!(refs[1]["name"], "Plans");
    assert_eq!(refs[1]["label"], Value::Null);
    // The file wasn't asked about again.
    assert_eq!(
        asked_links(&llm).await,
        [
            "Fill in the form [THIS LINK]",
            "and the doc [THIS LINK]",
            "See [THIS LINK] and"
        ]
    );
}

#[tokio::test]
async fn attached_files_arent_labelled() {
    let llm = MockServer::start().await;
    let unseen = "1UnseenAbCdEfGhIjKlMnOpQr";
    let unseen_link = format!("https://docs.google.com/document/d/{unseen}/edit");
    mock_labels(
        &llm,
        &[
            ("Notes: [THIS LINK]", "Meeting notes"),
            ("agenda: [THIS LINK]", "Agenda"),
        ],
    )
    .await;
    let app = setup(&llm).await;
    db::save_drive_file(&app.pool, unseen, None, chrono::Utc::now())
        .await
        .unwrap();
    let attachment = EventAttachment {
        name: "Notes".to_string(),
        icon: None,
    };
    app.source("a").set_events(vec![SourceEvent {
        links_text: Some(format!(
            "Notes: {unseen_link}, agenda: https://example.com/agenda"
        )),
        references: vec![
            references::google_drive(unseen),
            references::web("https://example.com/agenda").unwrap(),
        ],
        attachments: [(unseen.to_string(), attachment)].into_iter().collect(),
        ..event("meeting")
    }]);
    app.refresh("work").await;

    let agenda = wait_for_agenda(&app, |a| a[0]["references"][1]["label"] == "Agenda").await;
    assert_eq!(agenda[0]["references"][0]["name"], "Notes");
    assert_eq!(agenda[0]["references"][0]["label"], Value::Null);
    assert_eq!(asked_links(&llm).await, ["agenda: [THIS LINK]"]);
    assert_eq!(label_count(&app).await, 1);
}

#[tokio::test]
async fn declined_and_finished_events_arent_labelled() {
    let llm = MockServer::start().await;
    mock_labels(
        &llm,
        &[
            ("The declined doc: [THIS LINK]", "Declined doc"),
            ("The over doc: [THIS LINK]", "Over doc"),
            ("The all-day doc: [THIS LINK]", "All-day doc"),
            ("The now doc: [THIS LINK]", "Now doc"),
        ],
    )
    .await;
    let app = setup(&llm).await;
    let linking = |event: SourceEvent| {
        let link = format!("https://example.com/{}", event.id);
        SourceEvent {
            links_text: Some(format!("The {} doc: {link}", event.id)),
            references: vec![references::web(&link).unwrap()],
            ..event
        }
    };
    let now = chrono::Utc::now();
    let today = now.date_naive();
    app.source("a").set_events(vec![
        linking(SourceEvent {
            response: EventResponse::Declined,
            ..event("declined")
        }),
        linking(SourceEvent {
            time: EventTime::Timed {
                start: now - chrono::Duration::hours(3),
                end: now - chrono::Duration::hours(2),
            },
            ..event("over")
        }),
        // All-day events are kept, even yesterday's.
        linking(SourceEvent {
            time: EventTime::AllDay {
                start: today - chrono::Duration::days(1),
                end: today,
            },
            ..event("all-day")
        }),
        linking(event("now")),
    ]);
    app.refresh("work").await;

    // The last by start, so the others have been considered.
    wait_for_agenda(&app, |a| {
        a.as_array()
            .unwrap()
            .iter()
            .any(|e| e["references"][0]["label"] == "Now doc")
    })
    .await;
    assert_eq!(
        asked_links(&llm).await,
        ["The all-day doc: [THIS LINK]", "The now doc: [THIS LINK]"]
    );
    assert_eq!(label_count(&app).await, 2);
}

/// Mocks the model answering requests that mention `text` with `response`,
/// before any other mock.
async fn mock_mentioning(llm: &MockServer, text: &str, response: ResponseTemplate) {
    let text = text.to_string();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(move |request: &wiremock::Request| {
            String::from_utf8_lossy(&request.body).contains(&text)
        })
        .respond_with(response)
        .with_priority(1)
        .mount(llm)
        .await;
}

/// How many requests to the model mentioned `text`.
async fn mentioning(llm: &MockServer, text: &str) -> usize {
    requests(llm)
        .await
        .iter()
        .filter(|request| request.to_string().contains(text))
        .count()
}

/// A Slack-like message whose title the model writes from `text`, showing
/// its first line until it has.
fn message(id: &str, text: &str) -> SourceItem {
    SourceItem {
        title: SummarizableString::summarize(text, text.lines().next().unwrap()),
        ..item(id, 1, None)
    }
}

/// An item's stored (shown) title.
async fn title(app: &TestApp, id: &str) -> String {
    sqlx::query_scalar("SELECT title FROM items WHERE item_id = ?1")
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

/// Waits until the condition holds.
async fn eventually(mut condition: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !condition().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_failing_request_doesnt_stop_the_others() {
    let llm = MockServer::start().await;
    mock_mentioning(&llm, "Broken", ResponseTemplate::new(500)).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("Done"))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    // Let adding the source settle, so only the refresh calls for a pass.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let items = vec![
        // Before the others, by id.
        message("a-broken", "Broken message\nwith more"),
        message("b-fine", "Fine message\nwith more"),
        referring("patch"),
        referring("bug"),
        with_links(
            "task",
            "Fill in this https://example.com/form",
            vec![references::web("https://example.com/form").unwrap()],
        ),
    ];
    app.source("a").set_items(items.clone());
    app.refresh("work").await;

    eventually(async || {
        let group = app
            .get("/api/contexts/work/items")
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["summary"] == "Done");
        title(&app, "b-fine").await == "Done" && group && label_count(&app).await == 1
    })
    .await;
    assert_eq!(title(&app, "a-broken").await, "Broken message");
    // The events the pass sent don't make another pass, which would ask
    // again.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(mentioning(&llm, "Broken").await, 1);

    // The next pass tries it again.
    let mut more = items.clone();
    more.push(item("other", 1, None));
    app.source("a").set_items(more);
    app.refresh("work").await;
    eventually(async || mentioning(&llm, "Broken").await == 2).await;
}

#[tokio::test]
async fn a_fetch_during_a_pass_makes_another() {
    let llm = MockServer::start().await;
    mock_mentioning(
        &llm,
        "Slow",
        reply("Slow done").set_delay(Duration::from_millis(500)),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(reply("Done"))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    app.source("a")
        .set_items(vec![message("slow", "Slow message\nwith more")]);
    app.refresh("work").await;
    // While the model is writing the slow one's title.
    tokio::time::sleep(Duration::from_millis(200)).await;
    app.source("a").set_items(vec![
        message("slow", "Slow message\nwith more"),
        message("later", "Later message\nwith more"),
    ]);
    app.refresh("work").await;

    eventually(async || title(&app, "later").await == "Done").await;
    assert_eq!(title(&app, "slow").await, "Slow done");
}

#[tokio::test]
async fn replies_cut_off_arent_used_or_asked_for_again() {
    let llm = MockServer::start().await;
    mock_mentioning(
        &llm,
        "Long",
        ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{
                "message": { "role": "assistant", "content": "Review the long pla" },
                "finish_reason": "length",
            }],
        })),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{
                "message": { "role": "assistant", "content": "Done" },
                "finish_reason": "stop",
            }],
        })))
        .mount(&llm)
        .await;
    let app = setup(&llm).await;
    let long = message("a-long", "Long message\nwith more");
    app.source("a").set_items(vec![long.clone()]);
    app.refresh("work").await;
    wait_for_requests(&llm, 1).await;

    // A later item is written in the next pass, after the cut-off one.
    app.source("a")
        .set_items(vec![long, message("b-short", "Short message\nwith more")]);
    app.refresh("work").await;
    eventually(async || title(&app, "b-short").await == "Done").await;
    assert_eq!(title(&app, "a-long").await, "Long message");
    assert_eq!(mentioning(&llm, "Long").await, 1);
}

#[tokio::test]
async fn labels_saying_none_arent_shown() {
    let llm = MockServer::start().await;
    mock_labels(
        &llm,
        &[
            ("Notes: [THIS LINK]", "none - the text doesn't say"),
            ("then the doc [THIS LINK]", "None (no description)"),
            ("and the missing one [THIS LINK]", "Nonexistent page"),
        ],
    )
    .await;
    let app = setup(&llm).await;
    let link = |name: &str| references::web(&format!("https://example.com/{name}")).unwrap();
    app.source("a").set_items(vec![with_links(
        "task",
        "Notes: https://example.com/notes, then the doc https://example.com/doc. \
         Also this: https://example.com/other, and the missing one https://example.com/missing",
        vec![link("notes"), link("doc"), link("other"), link("missing")],
    )]);
    app.refresh("work").await;

    // The last, so the others have been asked about.
    let refs = wait_for_references(&app, |r| r[3]["label"] == "Nonexistent page").await;
    // The rest get "none" in some form ("None." for the third).
    for i in 0..3 {
        assert_eq!(refs[i]["label"], Value::Null, "{refs}");
    }
    assert_eq!(asked_links(&llm).await.len(), 4);
    assert_eq!(label_count(&app).await, 1);
}

/// The message's title, any group's summary and how many links are
/// labelled.
async fn written(app: &TestApp) -> (String, Option<String>, i64) {
    let summary = sqlx::query_scalar("SELECT MAX(summary) FROM groups")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    (title(app, "message").await, summary, label_count(app).await)
}

#[tokio::test]
async fn nothing_the_model_wrote_is_shown_without_summaries() {
    let llm = MockServer::start().await;
    mock_labels(&llm, &[("Fill in this [THIS LINK]", "Signup form")]).await;
    // Before the labels' "None." for everything else.
    mock_mentioning(&llm, "Item ", reply("Fix it")).await;
    mock_mentioning(&llm, "Please review", reply("Review the plan")).await;
    let app = setup(&llm).await;
    app.source("a").set_items(vec![
        message("message", "Hi all\nPlease review the plan"),
        referring("patch"),
        referring("bug"),
        with_links(
            "task",
            "Fill in this https://example.com/form",
            vec![references::web("https://example.com/form").unwrap()],
        ),
    ]);
    app.refresh("work").await;
    let all = ("Review the plan".to_string(), Some("Fix it".to_string()), 1);
    eventually(async || written(&app).await == all).await;
    let asked = requests(&llm).await.len();

    // Without summaries what the model wrote goes at once, and the item's
    // title is the source's after its first fetch.
    let no_summaries = "[polling]\nactive = \"1h\"\nidle = \"1h\"\n";
    let app = app.restart(no_summaries).await;
    let generated: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM generated")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(generated, 0);
    let (_, summary, labels) = written(&app).await;
    assert_eq!((summary, labels), (None, 0));
    eventually(async || written(&app).await == ("Hi all".to_string(), None, 0)).await;
    let api = app.get("/api/contexts/work/items").await;
    assert!(!api.to_string().contains("Review the plan"), "{api}");

    // With them again, it's all written again.
    let app = app
        .restart(&format!(
            "{no_summaries}[summaries]\nurl = \"{}/v1\"\nmodel = \"test-model\"\n",
            llm.uri()
        ))
        .await;
    eventually(async || written(&app).await == all).await;
    assert!(requests(&llm).await.len() >= asked + 3);
}
