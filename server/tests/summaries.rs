mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use tributary::db;
use tributary::sources::{SourceItem, SummarizableString, references};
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
