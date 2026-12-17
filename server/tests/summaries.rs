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
use wiremock::matchers::{body_string_contains, method, path};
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

/// Mocks the model labelling links: `labels` maps a link, as written, to the
/// label it writes, and any other link gets `None`, the model's word for
/// links the text doesn't explain.
async fn mock_labels(llm: &MockServer, labels: &[(&str, &str)]) {
    for (link, label) in labels {
        // The prompt ends with the link, and a newline, escaped in JSON.
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains(format!("Link: {link}\\n")))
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

/// The links the model was asked to label, as written.
async fn asked_links(llm: &MockServer) -> Vec<String> {
    requests(llm)
        .await
        .iter()
        .filter_map(|r| {
            let prompt = r["messages"][1]["content"].as_str()?;
            let (_, link) = prompt.rsplit_once("\nLink: ")?;
            Some(link.trim_end().to_string())
        })
        .collect()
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
            ("https://example.com/form", "Offsite signup form"),
            ("https://example.com/slides", "Kickoff slides"),
            ("https://example.com/empty", ""),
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
         https://example.com/form#again, https://example.com/empty",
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
    // Events first, and each link once, as written.
    assert_eq!(
        asked_links(&llm).await,
        [
            "https://example.com/slides",
            "https://example.com/form",
            "https://example.com/plain",
            "https://example.com/empty"
        ]
    );
    let sent = requests(&llm).await;
    let system = sent[1]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("no more than five words"), "{system}");
    // The title, the text, then the link.
    assert_eq!(
        sent[1]["messages"][1]["content"],
        "Title: Item task\nText:\nFill in <a href=\"https://example.com/form\">this</a> by \
         Friday, see https://example.com/plain and https://bugzil.la/1, and \
         https://example.com/form#again, https://example.com/empty\n\nLink: \
         https://example.com/form\n"
    );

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
    // Text that's only links isn't asked about.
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
    mock_labels(&llm, &[(&unseen_link, "Budget sheet")]).await;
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
        &format!("Read https://docs.google.com/document/d/{seen}/edit and {unseen_link}."),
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
    assert_eq!(asked_links(&llm).await, [unseen_link]);
}

#[tokio::test]
async fn short_links_are_asked_about_as_written() {
    let llm = MockServer::start().await;
    mock_labels(&llm, &[("https://forms.gle/abc", "Offsite signup")]).await;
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
    assert_eq!(asked_links(&llm).await, ["https://forms.gle/abc"]);
}

#[tokio::test]
async fn long_text_is_cut_around_the_link() {
    let llm = MockServer::start().await;
    mock_labels(&llm, &[("https://example.com/far", "Far page")]).await;
    let app = setup(&llm).await;
    // The link is also the start of an earlier one, far from it.
    let text = format!(
        "https://example.com/far-away {} https://example.com/far {}",
        "a".repeat(5000),
        "é".repeat(5000)
    );
    app.source("a").set_items(vec![with_links(
        "task",
        &text,
        vec![
            references::web("https://example.com/far-away").unwrap(),
            references::web("https://example.com/far").unwrap(),
        ],
    )]);
    app.refresh("work").await;

    wait_for_references(&app, |r| r[1]["label"] == "Far page").await;
    let sent = requests(&llm).await;
    let prompt = sent
        .iter()
        .filter_map(|r| r["messages"][1]["content"].as_str())
        .find(|prompt| prompt.ends_with("\nLink: https://example.com/far\n"))
        .unwrap();
    let (_, text) = prompt.split_once("\nText:\n").unwrap();
    let (text, _) = text.split_once("\n\nLink: ").unwrap();
    assert_eq!(text.chars().count(), 4000);
    // Centred on the link itself, not where the earlier one starts.
    assert!(!text.contains("far-away"), "{text}");
    let link = text.find("https://example.com/far").unwrap();
    assert_eq!(
        text[..link].chars().count(),
        2000 - "https://example.com/far".len() / 2
    );
}

#[tokio::test]
async fn items_are_described_by_their_shown_titles() {
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("Reply with only a title"))
        .respond_with(reply("Review the plan"))
        .with_priority(1)
        .mount(&llm)
        .await;
    mock_labels(&llm, &[("https://example.com/plan", "The plan")]).await;
    let app = setup(&llm).await;
    let text = "Hi all\nPlease review https://example.com/plan";
    app.source("a").set_items(vec![SourceItem {
        title: SummarizableString::summarize(text, "Hi all"),
        ..with_links(
            "message",
            text,
            vec![references::web("https://example.com/plan").unwrap()],
        )
    }]);
    app.refresh("work").await;

    wait_for_references(&app, |r| r[0]["label"] == "The plan").await;
    let prompt = requests(&llm)
        .await
        .iter()
        .filter_map(|r| r["messages"][1]["content"].as_str().map(str::to_string))
        .find(|prompt| prompt.contains("\nLink: "))
        .unwrap();
    // The model's title, not the whole message again.
    assert!(prompt.starts_with("Title: Review the plan\n"), "{prompt}");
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
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("Fill in"))
        .respond_with(reply("Offsite signup"))
        .with_priority(1)
        .mount(&llm)
        .await;
    mock_labels(&llm, &[]).await;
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
        &format!("Fill in https://example.com/form and {unseen_link}"),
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
            "https://example.com/form",
            unseen_link.as_str(),
            "https://example.com/form"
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
            (&unseen_link, "Meeting notes"),
            ("https://example.com/agenda", "Agenda"),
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
    assert_eq!(asked_links(&llm).await, ["https://example.com/agenda"]);
    assert_eq!(label_count(&app).await, 1);
}

#[tokio::test]
async fn declined_and_finished_events_arent_labelled() {
    let llm = MockServer::start().await;
    mock_labels(
        &llm,
        &[
            ("https://example.com/declined", "Declined doc"),
            ("https://example.com/over", "Over doc"),
            ("https://example.com/all-day", "All-day doc"),
            ("https://example.com/now", "Now doc"),
        ],
    )
    .await;
    let app = setup(&llm).await;
    let linking = |event: SourceEvent| {
        let link = format!("https://example.com/{}", event.id);
        SourceEvent {
            links_text: Some(format!("Doc: {link}")),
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
        ["https://example.com/all-day", "https://example.com/now"]
    );
    assert_eq!(label_count(&app).await, 2);
}
