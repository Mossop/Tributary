//! The agenda: events from a context's sources.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use serde_json::{Value, json};

use common::{TestApp, date, item, start};
use tributary::db::{self, DriveFile};
use tributary::sources::references::{bugzilla, google_drive, in_text, web};
use tributary::sources::{EventAttachment, EventResponse, EventTime, SourceEvent};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// An event starting `hour` hours into 5 January 2026, for an hour.
fn event(id: &str, hour: i64) -> SourceEvent {
    let start = Utc.with_ymd_and_hms(2026, 1, 5, 0, 0, 0).unwrap() + Duration::hours(hour);
    SourceEvent {
        id: id.to_string(),
        title: format!("Event {id}"),
        url: format!("https://calendar.example/{id}"),
        link: None,
        color: None,
        ical_uid: None,
        conference_url: None,
        recurring: false,
        response: EventResponse::None,
        references: Vec::new(),
        links_text: None,
        attachments: Default::default(),
        time: EventTime::Timed {
            start,
            end: start + Duration::hours(1),
        },
    }
}

/// A copy of an occurrence: `uid` names the event.
fn copy(id: &str, uid: &str, hour: i64, response: EventResponse) -> SourceEvent {
    SourceEvent {
        ical_uid: Some(uid.to_string()),
        response,
        ..event(id, hour)
    }
}

async fn agenda(app: &TestApp, context: &str) -> Value {
    app.get(&format!("/api/contexts/{context}/agenda")).await
}

/// `source key/event id` of each event in a context's agenda.
async fn agenda_ids(app: &TestApp, context: &str) -> Vec<String> {
    agenda(app, context)
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let source = e["source_id"].as_str().unwrap();
            let key = ["a", "b", "c"]
                .into_iter()
                .find(|key| app.source_exists(key) && app.id(key) == source)
                .unwrap_or(source);
            format!("{key}/{}", e["id"].as_str().unwrap())
        })
        .collect()
}

#[tokio::test]
async fn a_source_in_two_contexts_lists_its_events_in_each() {
    let app = start().await;
    app.add_context("other").await;
    app.add_shared_source("a", &["default", "other"]).await;
    app.source("a").set_events(vec![event("shared", 9)]);
    app.refresh("default").await;

    assert_eq!(agenda_ids(&app, "default").await, ["a/shared"]);
    assert_eq!(agenda_ids(&app, "other").await, ["a/shared"]);
}

#[tokio::test]
async fn lists_a_contexts_events_by_start() {
    let app = start().await;
    app.add_context("other").await;
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.add_source("c", "other").await;
    app.source("a").set_events(vec![
        event("late", 15),
        SourceEvent {
            time: EventTime::AllDay {
                start: date(5),
                end: date(6),
            },
            ..event("all-day", 0)
        },
    ]);
    app.source("b").set_events(vec![SourceEvent {
        conference_url: Some("https://meet.example/early".to_string()),
        ..event("early", 9)
    }]);
    // Items and events can come from the same source.
    app.source("b").set_items(vec![item("task", 1, None)]);
    app.source("c").set_events(vec![event("elsewhere", 10)]);
    app.refresh("default").await;
    app.refresh("other").await;

    assert_eq!(
        agenda_ids(&app, "default").await,
        ["a/all-day", "b/early", "a/late"]
    );
    assert_eq!(agenda_ids(&app, "other").await, ["c/elsewhere"]);
    // Events aren't items.
    assert_eq!(app.ids("/api/contexts/default/items").await, ["b/task"]);

    let events = agenda(&app, "default").await;
    assert_eq!(
        events[0],
        json!({
            "source_id": app.id("a"),
            "id": "all-day",
            "title": "Event all-day",
            "url": "https://calendar.example/all-day",
            "link": null,
            "color": null,
            "ical_uid": null,
            "conference_url": null,
            "response": "none",
            "recurring": false,
            "references": [],
            "all_day": true,
            "start": "2026-01-05",
            "end": "2026-01-06",
        })
    );
    assert_eq!(events[1]["all_day"], false);
    assert_eq!(events[1]["conference_url"], "https://meet.example/early");
    assert_eq!(events[1]["start"], "2026-01-05T09:00:00Z");
    assert_eq!(events[1]["end"], "2026-01-05T10:00:00Z");
}

#[tokio::test]
async fn lists_copies_of_an_occurrence_once() {
    let app = start().await;
    // Sources are in order of name: "Source a", then "Source b".
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.source("a").set_events(vec![
        // Not an attendee in a's copy.
        copy("standup", "standup@x", 9, EventResponse::None),
        copy("shared", "shared@x", 11, EventResponse::None),
        // Occurrences of a recurring event share their uid.
        copy("weekly-1", "weekly@x", 12, EventResponse::Accepted),
        copy("weekly-2", "weekly@x", 12 + 24 * 7, EventResponse::Accepted),
        // Without a uid, nothing's a copy.
        event("plain", 13),
    ]);
    app.source("b").set_events(vec![
        copy("standup-b", "standup@x", 9, EventResponse::Tentative),
        copy("shared-b", "shared@x", 11, EventResponse::None),
        event("plain", 13),
    ]);
    app.refresh("default").await;

    assert_eq!(
        agenda_ids(&app, "default").await,
        [
            // The copy the user is an attendee of.
            "b/standup-b",
            // Else the first source's.
            "a/shared",
            "a/weekly-1",
            "a/plain",
            "b/plain",
            "a/weekly-2",
        ]
    );
}

#[tokio::test]
async fn leaves_out_declined_occurrences() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.source("a").set_events(vec![
        copy("review", "review@x", 9, EventResponse::Accepted),
        copy("lunch", "lunch@x", 12, EventResponse::Declined),
        copy("weekly-1", "weekly@x", 14, EventResponse::Declined),
        copy("weekly-2", "weekly@x", 14 + 24, EventResponse::Accepted),
    ]);
    // Declined in another calendar's copy.
    app.source("b").set_events(vec![copy(
        "review-b",
        "review@x",
        9,
        EventResponse::Declined,
    )]);
    app.refresh("default").await;
    // Only the occurrence declined is left out.
    assert_eq!(agenda_ids(&app, "default").await, ["a/weekly-2"]);
}

#[tokio::test]
async fn lists_events_references_described() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    db::save_drive_file(
        &app.pool,
        "doc",
        Some(&DriveFile {
            name: "Agenda notes".to_string(),
            url: Some("https://docs.google.com/document/d/doc/edit".to_string()),
            icon: Some("https://example.com/doc.png".to_string()),
        }),
        Utc::now(),
    )
    .await
    .unwrap();
    app.source("a").set_events(vec![
        SourceEvent {
            references: vec![
                google_drive("doc"),
                google_drive("unknown-doc"),
                bugzilla(5),
                web("https://example.com/notes").unwrap(),
                google_drive("attached-doc"),
            ],
            // Names an attached file only if the lookup didn't find it.
            attachments: [
                ("doc", "Attached title"),
                ("attached-doc", "Attached notes"),
            ]
            .into_iter()
            .map(|(id, name)| {
                let attachment = EventAttachment {
                    name: name.to_string(),
                    icon: Some("https://example.com/attached.png".to_string()),
                };
                (id.to_string(), attachment)
            })
            .collect(),
            ..event("meeting", 9)
        },
        // The user isn't an attendee of this copy, so b's is shown.
        SourceEvent {
            references: vec![bugzilla(1)],
            ..copy("review", "review@x", 11, EventResponse::None)
        },
    ]);
    app.source("b").set_events(vec![SourceEvent {
        references: vec![bugzilla(2)],
        ..copy("review-b", "review@x", 11, EventResponse::Accepted)
    }]);
    app.refresh("default").await;
    // Labels show only for links not named otherwise.
    for (source, id) in [
        ("google_drive", "doc"),
        ("google_drive", "unknown-doc"),
        ("web", "https://example.com/notes"),
        ("google_drive", "attached-doc"),
    ] {
        sqlx::query(
            "INSERT INTO link_labels (owner, source_id, owner_id, ref_source, ref_id, label)
             VALUES ('event', ?1, 'meeting', ?2, ?3, 'A label')",
        )
        .bind(app.id("a"))
        .bind(source)
        .bind(id)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let events = agenda(&app, "default").await;
    assert_eq!(
        events[0]["references"],
        json!([
            {
                "source": "google_drive",
                "id": "doc",
                "name": "Agenda notes",
                "url": "https://docs.google.com/document/d/doc/edit",
                "icon": "https://example.com/doc.png",
                "label": null,
            },
            {
                "source": "google_drive",
                "id": "unknown-doc",
                "name": "Google Drive file",
                "url": "https://drive.google.com/open?id=unknown-doc",
                "icon": "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png",
                "label": "A label",
            },
            {
                "source": "bugzilla",
                "id": "5",
                "name": "Bug 5",
                "url": "https://bugzilla.mozilla.org/show_bug.cgi?id=5",
                "icon": events[0]["references"][2]["icon"],
                "label": null,
            },
            {
                "source": "web",
                "id": "https://example.com/notes",
                "name": "example.com",
                "url": "https://example.com/notes",
                "icon": "https://example.com/favicon.ico",
                "label": "A label",
            },
            {
                "source": "google_drive",
                "id": "attached-doc",
                "name": "Attached notes",
                "url": "https://drive.google.com/open?id=attached-doc",
                "icon": "https://example.com/attached.png",
                "label": null,
            },
        ])
    );
    // The kept copy's references alone.
    assert_eq!(events[1]["id"], "review-b");
    assert_eq!(events[1]["references"][0]["id"], "2");
    assert_eq!(events[1]["references"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn resolves_short_links_in_events_references() {
    let app = start().await;
    app.add_source("a", "default").await;
    // Resolved already, so nothing's requested.
    db::save_short_link(
        &app.pool,
        "https://bit.ly/bug",
        Some("https://bugzilla.mozilla.org/show_bug.cgi?id=7"),
        Utc::now(),
    )
    .await
    .unwrap();
    app.source("a").set_events(vec![SourceEvent {
        references: vec![web("https://bit.ly/bug").unwrap()],
        ..event("meeting", 9)
    }]);
    app.refresh("default").await;
    let events = agenda(&app, "default").await;
    assert_eq!(events[0]["references"][0]["source"], "bugzilla");
    assert_eq!(events[0]["references"][0]["id"], "7");
}

#[tokio::test]
async fn only_follows_links_to_shorteners() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(
            ResponseTemplate::new(301)
                .insert_header("location", "https://bugzilla.mozilla.org/show_bug.cgi?id=7"),
        )
        .expect(0)
        .mount(&server)
        .await;
    let app = start().await;
    app.add_source("a", "default").await;
    // Split by hand, its host would be bit.ly, after the `@`, but `\` is `/`,
    // so it's the mock server's.
    let uri = server.uri();
    app.source("a").set_events(vec![SourceEvent {
        references: in_text(&format!("See {uri}\\@bit.ly/x")),
        ..event("meeting", 9)
    }]);
    app.refresh("default").await;
    let events = agenda(&app, "default").await;
    assert_eq!(
        events[0]["references"][0]["id"],
        format!("{uri}/@bit.ly/x").as_str()
    );
    assert_eq!(events[0]["references"][0]["name"], "127.0.0.1");
}

#[tokio::test]
async fn deleting_a_source_deletes_its_events() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.source("a").set_events(vec![event("one", 9)]);
    app.source("b").set_events(vec![event("two", 10)]);
    app.refresh("default").await;
    assert_eq!(agenda_ids(&app, "default").await, ["a/one", "b/two"]);

    let (status, _) = app
        .request(Method::DELETE, &format!("/api/sources/{a}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(agenda_ids(&app, "default").await, ["b/two"]);
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agenda_events WHERE source_id = ?1")
        .bind(&a)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn fetches_replace_events_and_failures_keep_them() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.source("a")
        .set_events(vec![event("one", 9), event("two", 10)]);
    app.refresh("default").await;
    assert_eq!(agenda_ids(&app, "default").await, ["a/one", "a/two"]);

    app.source("a").set_events(vec![event("two", 10)]);
    app.refresh("default").await;
    assert_eq!(agenda_ids(&app, "default").await, ["a/two"]);

    app.source("a").set_error("calendar unavailable");
    app.refresh("default").await;
    assert_eq!(agenda_ids(&app, "default").await, ["a/two"]);
}

#[tokio::test]
async fn unknown_contexts_have_no_agenda() {
    let app = start().await;
    let (status, body) = app
        .request(Method::GET, "/api/contexts/nope/agenda", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({ "error": "unknown context `nope`" }));
}

async fn respond(app: &TestApp, source: &str, event: &str, body: Value) -> (StatusCode, Value) {
    app.request(
        Method::PUT,
        &format!("/api/agenda/{source}/{event}/response"),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn stores_whether_events_recur() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.source("a").set_events(vec![
        SourceEvent {
            recurring: true,
            ..event("weekly", 9)
        },
        event("once", 10),
    ]);
    app.refresh("default").await;
    let events = agenda(&app, "default").await;
    assert_eq!(events[0]["recurring"], true);
    assert_eq!(events[1]["recurring"], false);
}

#[tokio::test]
async fn answers_invitations() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a").set_events(vec![
        copy("one", "one@x", 9, EventResponse::Unanswered),
        copy("two", "two@x", 10, EventResponse::Tentative),
        copy("three", "three@x", 11, EventResponse::Accepted),
    ]);
    app.refresh("default").await;

    let (status, body) = respond(&app, &a, "one", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // Refreshed, so the answer shows straight away.
    assert_eq!(agenda(&app, "default").await[0]["response"], "accepted");

    let (status, _) = respond(
        &app,
        &a,
        "two",
        json!({ "response": "declined", "note": "  Away  " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // A blank note is no note.
    let (status, _) = respond(
        &app,
        &a,
        "three",
        json!({ "response": "declined", "note": " " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    assert_eq!(
        app.source("a").responses(),
        [
            ("one".to_string(), EventResponse::Accepted, None),
            (
                "two".to_string(),
                EventResponse::Declined,
                Some("Away".to_string())
            ),
            ("three".to_string(), EventResponse::Declined, None),
        ]
    );
    // Declined events aren't listed.
    assert_eq!(agenda_ids(&app, "default").await, ["a/one"]);
}

#[tokio::test]
async fn answers_the_kept_copy_of_a_merged_event() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.source("a")
        .set_events(vec![copy("review", "review@x", 9, EventResponse::None)]);
    app.source("b").set_events(vec![copy(
        "review-b",
        "review@x",
        9,
        EventResponse::Unanswered,
    )]);
    app.refresh("default").await;

    let events = agenda(&app, "default").await;
    let (source, id) = (
        events[0]["source_id"].as_str().unwrap(),
        events[0]["id"].as_str().unwrap(),
    );
    let (status, _) = respond(&app, source, id, json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.source("b").responses(),
        [("review-b".to_string(), EventResponse::Accepted, None)]
    );
    assert!(app.source("a").responses().is_empty());
    assert_eq!(agenda(&app, "default").await[0]["response"], "accepted");
}

#[tokio::test]
async fn refuses_bad_answers() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a")
        .set_events(vec![copy("one", "one@x", 9, EventResponse::Unanswered)]);
    app.refresh("default").await;

    for response in ["tentative", "unanswered", "none", "maybe"] {
        let (status, _) = respond(&app, &a, "one", json!({ "response": response })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    }
    let (status, body) = respond(&app, &a, "nope", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({ "error": "unknown event `nope`" }));
    let (status, _) = respond(&app, "nope", "one", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(app.source("a").responses().is_empty());
}
