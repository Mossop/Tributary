//! The Google Calendar source, against a mocked Google.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use wiremock::matchers::{
    body_json, header, method, path, path_regex, query_param, query_param_is_missing,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{Answer, TestApp, start_with};
use tributary::{accounts, db};

async fn google_app(google: &MockServer) -> TestApp {
    let uri = google.uri();
    start_with(
        &format!(
            r#"
            [polling]
            active = "1h"
            idle = "1h"

            [google]
            client_id = "client"
            client_secret = "shh"
            token_url = "{uri}/token"
            calendar_api_url = "{uri}/calendar/v3"
            drive_api_url = "{uri}/drive/v3"
            "#
        ),
        db::connect_in_memory().await.unwrap(),
    )
    .await
}

/// Adds a Google account that can look up Drive files, with access tokens
/// refreshed to `access-token`, returning its id.
async fn add_account(app: &TestApp, google: &MockServer) -> String {
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access-token",
            "expires_in": 3600,
        })))
        .mount(google)
        .await;
    accounts::save_account(
        &app.pool,
        &accounts::NewAccount {
            provider: "google",
            subject: "1",
            name: "me@example.com",
            secret: "refresh-me",
            scopes: "openid email https://www.googleapis.com/auth/drive.metadata.readonly",
            api_url: None,
            workspace_id: None,
        },
    )
    .await
    .unwrap()
}

/// The calendar `work`, with its colour, and the event colour palette.
async fn mock_calendar(google: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/calendar/v3/users/me/calendarList/work"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "work",
            "summary": "me@example.com",
            "backgroundColor": "#9fe1e7",
        })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path("/calendar/v3/colors"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "calendar": { "1": { "background": "#ac725e", "foreground": "#1d1d1d" } },
            "event": {
                "1": { "background": "#a4bdfc", "foreground": "#1d1d1d" },
                "11": { "background": "#dc2127", "foreground": "#1d1d1d" },
            },
        })))
        .mount(google)
        .await;
}

fn timed(id: &str, start: &str, end: &str) -> Value {
    json!({
        "id": id,
        "status": "confirmed",
        "summary": format!("Event {id}"),
        "htmlLink": format!("https://www.google.com/calendar/event?eid={id}"),
        "iCalUID": format!("{id}@google.com"),
        "eventType": "default",
        "start": { "dateTime": start, "timeZone": "Europe/London" },
        "end": { "dateTime": end, "timeZone": "Europe/London" },
    })
}

fn all_day(id: &str, start: &str, end: &str) -> Value {
    json!({
        "id": id,
        "summary": format!("Event {id}"),
        "htmlLink": format!("https://www.google.com/calendar/event?eid={id}"),
        "start": { "date": start },
        "end": { "date": end },
    })
}

/// Mocks the calendar's events as two pages.
async fn mock_events(google: &MockServer, first: Vec<Value>, second: Vec<Value>) {
    let events = || path("/calendar/v3/calendars/work/events");
    Mock::given(method("GET"))
        .and(events())
        .and(query_param("pageToken", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": second })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(events())
        .and(query_param_is_missing("pageToken"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": first,
            "nextPageToken": "page-2",
        })))
        .mount(google)
        .await;
}

async fn add_calendar_source(app: &TestApp, account: &str, all_day: bool) -> String {
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "google-calendar",
                "name": "Calendar",
                "contexts": ["default"],
                "config": { "account": account, "calendar": "work", "all_day": all_day },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    body["id"].as_str().unwrap().to_string()
}

async fn agenda(app: &TestApp) -> Vec<Value> {
    app.get("/api/contexts/default/agenda")
        .await
        .as_array()
        .unwrap()
        .clone()
}

async fn agenda_ids(app: &TestApp) -> Vec<String> {
    agenda(app)
        .await
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn is_listed_as_an_events_only_type() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let types = app.get("/api/source-types").await;
    let calendar = types
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "google-calendar")
        .unwrap();
    assert_eq!(calendar["name"], "Google Calendar");
    assert_eq!(calendar["events_only"], true);
    assert_eq!(calendar["fields"][2]["key"], "all_day");
    assert_eq!(calendar["fields"][2]["kind"], "checkbox");
    assert_eq!(calendar["fields"][2]["required"], false);
    let tasks = types
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "google-tasks")
        .unwrap();
    assert_eq!(tasks["events_only"], false);
    assert_eq!(tasks["jobs_only"], false);
}

#[tokio::test]
async fn lists_calendars_as_options() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    let list = || path("/calendar/v3/users/me/calendarList");
    Mock::given(method("GET"))
        .and(list())
        .and(query_param("pageToken", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{ "id": "holidays", "summary": "Holidays" }],
        })))
        .mount(&google)
        .await;
    Mock::given(method("GET"))
        .and(list())
        .and(query_param_is_missing("pageToken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [
                { "id": "me@example.com", "summary": "me@example.com", "summaryOverride": "Me" },
                { "id": "team", "summary": "Team", "summaryOverride": "" },
            ],
            "nextPageToken": "page-2",
        })))
        .mount(&google)
        .await;

    let (status, options) = app
        .request(
            Method::POST,
            "/api/source-types/google-calendar/fields/calendar/options",
            Some(json!({ "config": { "account": account } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(
        options,
        json!([
            { "value": "me@example.com", "label": "Me" },
            { "value": "team", "label": "Team" },
            { "value": "holidays", "label": "Holidays" },
        ])
    );

    // No account chosen yet.
    let (_, options) = app
        .request(
            Method::POST,
            "/api/source-types/google-calendar/fields/calendar/options",
            Some(json!({ "config": {} })),
        )
        .await;
    assert_eq!(options, json!([]));
}

#[tokio::test]
async fn fetches_events_around_now() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    mock_events(
        &google,
        vec![timed(
            "a",
            "2026-01-05T09:00:00+00:00",
            "2026-01-05T10:00:00+00:00",
        )],
        vec![timed(
            "b",
            "2026-01-05T11:00:00+01:00",
            "2026-01-05T11:30:00+01:00",
        )],
    )
    .await;
    let before = Utc::now();
    add_calendar_source(&app, &account, false).await;

    let events = agenda(&app).await;
    assert_eq!(events.len(), 2);
    // Both pages, in order of start.
    assert_eq!(
        events[0],
        json!({
            "source_id": events[0]["source_id"],
            "id": "a",
            "title": "Event a",
            "url": "https://www.google.com/calendar/event?eid=a",
            "link": "https://accounts.google.com/AccountChooser?Email=me%40example.com\
                     &continue=https%3A%2F%2Fwww.google.com%2Fcalendar%2Fevent%3Feid%3Da",
            // The calendar's colour, as the event has none.
            "color": "#9fe1e7",
            "ical_uid": "a@google.com",
            "conference_url": null,
            // The user's own event.
            "response": "none",
            "recurring": false,
            "references": [],
            "all_day": false,
            "start": "2026-01-05T09:00:00Z",
            "end": "2026-01-05T10:00:00Z",
        })
    );
    // In UTC.
    assert_eq!(events[1]["id"], "b");
    assert_eq!(events[1]["start"], "2026-01-05T10:00:00Z");

    // Each occurrence of recurring events, in order, from a day ago to three
    // days ahead.
    let requests = google.received_requests().await.unwrap();
    let request = requests
        .iter()
        .find(|r| r.url.path() == "/calendar/v3/calendars/work/events")
        .unwrap();
    let query = |key: &str| {
        request
            .url
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap()
    };
    assert_eq!(query("singleEvents"), "true");
    assert_eq!(query("orderBy"), "startTime");
    let time = |key: &str| query(key).parse::<DateTime<Utc>>().unwrap();
    let after = Utc::now();
    let from = time("timeMin");
    let to = time("timeMax");
    // Whole seconds.
    let before = before - Duration::seconds(1);
    assert!(before - Duration::days(1) <= from && from <= after - Duration::days(1));
    assert!(before + Duration::days(3) <= to && to <= after + Duration::days(3));
}

#[tokio::test]
async fn leaves_out_cancelled_and_status_events() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let event = |id: &str, field: &str, value: &str| {
        let mut event = timed(id, "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
        event[field] = value.into();
        event
    };
    mock_events(
        &google,
        vec![
            event("cancelled", "status", "cancelled"),
            // Cancelled occurrences may have no times.
            json!({ "id": "bare", "status": "cancelled" }),
            event("working", "eventType", "workingLocation"),
            event("away", "eventType", "outOfOffice"),
            event("focus", "eventType", "focusTime"),
            event("mail", "eventType", "fromGmail"),
            event("birthday", "eventType", "birthday"),
            event("tentative", "status", "tentative"),
        ],
        vec![],
    )
    .await;
    add_calendar_source(&app, &account, false).await;
    assert_eq!(agenda_ids(&app).await, ["birthday", "mail", "tentative"]);
}

#[tokio::test]
async fn shows_all_day_events_only_when_asked() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    mock_events(
        &google,
        vec![
            all_day("holiday", "2026-01-05", "2026-01-06"),
            timed("a", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z"),
        ],
        vec![],
    )
    .await;
    let source = add_calendar_source(&app, &account, false).await;
    assert_eq!(agenda_ids(&app).await, ["a"]);

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/sources/{source}"),
            Some(json!({
                "name": "Calendar",
                "contexts": ["default"],
                "config": { "account": account, "calendar": "work", "all_day": true },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    app.refresh("default").await;
    let events = agenda(&app).await;
    assert_eq!(events[0]["id"], "holiday");
    assert_eq!(events[0]["all_day"], true);
    assert_eq!(events[0]["start"], "2026-01-05");
    // Exclusive, as Google gives it.
    assert_eq!(events[0]["end"], "2026-01-06");
    assert_eq!(events[1]["id"], "a");
}

#[tokio::test]
async fn maps_responses_colours_and_titles() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let invited = |id: &str, response: Option<&str>| {
        let mut event = timed(id, "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
        let mut me = json!({ "email": "me@example.com", "self": true });
        if let Some(response) = response {
            me["responseStatus"] = response.into();
        }
        event["attendees"] = json!([
            { "email": "them@example.com", "responseStatus": "accepted" },
            me,
        ]);
        event
    };
    let mut coloured = timed("coloured", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    coloured["colorId"] = "11".into();
    let mut unknown_colour = timed("unknown", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    unknown_colour["colorId"] = "99".into();
    let mut untitled = timed("untitled", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    untitled.as_object_mut().unwrap().remove("summary");
    let mut blank = timed("blank", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    blank["summary"] = " ".into();
    // Others answered, but the user isn't an attendee.
    let mut not_mine = timed("not-mine", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    not_mine["attendees"] = json!([{ "email": "them@example.com", "responseStatus": "accepted" }]);
    mock_events(
        &google,
        vec![
            invited("accepted", Some("accepted")),
            invited("tentative", Some("tentative")),
            invited("unanswered", Some("needsAction")),
            invited("unset", None),
            coloured,
            unknown_colour,
            untitled,
            blank,
            not_mine,
        ],
        vec![],
    )
    .await;
    add_calendar_source(&app, &account, false).await;
    let events = agenda(&app).await;
    let event = |id: &str| events.iter().find(|e| e["id"] == id).unwrap().clone();
    assert_eq!(event("accepted")["response"], "accepted");
    assert_eq!(event("tentative")["response"], "tentative");
    assert_eq!(event("unanswered")["response"], "unanswered");
    assert_eq!(event("unset")["response"], "unanswered");
    assert_eq!(event("not-mine")["response"], "none");
    assert_eq!(event("coloured")["color"], "#dc2127");
    assert_eq!(event("unknown")["color"], "#9fe1e7");
    assert_eq!(event("untitled")["title"], "(No title)");
    assert_eq!(event("blank")["title"], "(No title)");
}

#[tokio::test]
async fn finds_video_calls() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let event = |id: &str| timed(id, "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    let mut meet = event("meet");
    meet["hangoutLink"] = "https://meet.google.com/abc-defg-hij".into();
    meet["conferenceData"] = json!({
        "entryPoints": [
            { "entryPointType": "phone", "uri": "tel:+1-555-0100" },
            { "entryPointType": "video", "uri": "https://meet.google.com/abc-defg-hij" },
        ],
    });
    // An add-on's conference has no `hangoutLink`.
    let mut zoom = event("zoom");
    zoom["conferenceData"] = json!({
        "entryPoints": [{ "entryPointType": "video", "uri": "https://example.zoom.us/j/123" }],
    });
    let mut hangout = event("hangout");
    hangout["hangoutLink"] = "https://meet.google.com/xyz".into();
    let mut phone = event("phone");
    phone["conferenceData"] = json!({
        "entryPoints": [{ "entryPointType": "phone", "uri": "tel:+1-555-0100" }],
    });
    // Calls only linked to, the first in the description or else location.
    let mut linked = event("linked");
    linked["description"] = "Agenda: https://example.com/agenda<br>\
        Join: <a href=\"https://example.zoom.us/j/456?pwd=abc\">Zoom</a> \
        or https://meet.google.com/abc-defg-hij"
        .into();
    linked["location"] = "https://teams.microsoft.com/l/meetup-join/19%3ameeting".into();
    let mut location = event("location");
    location["location"] = "https://meet.google.com/abc-defg-hij".into();
    // A conference beats a linked call.
    let mut both = event("both");
    both["hangoutLink"] = "https://meet.google.com/xyz".into();
    both["description"] = "https://example.zoom.us/j/456".into();
    // Not links to calls.
    let mut other = event("other");
    other["description"] = "https://zoom.us/rec/share/abc https://meet.google.com/ \
        https://notzoom.us/j/456"
        .into();
    mock_events(
        &google,
        vec![
            meet,
            zoom,
            hangout,
            phone,
            event("none"),
            linked,
            location,
            both,
            other,
        ],
        vec![],
    )
    .await;
    add_calendar_source(&app, &account, false).await;
    let events = agenda(&app).await;
    let event = |id: &str| events.iter().find(|e| e["id"] == id).unwrap().clone();
    let url = |id: &str| event(id)["conference_url"].clone();
    assert_eq!(url("meet"), "https://meet.google.com/abc-defg-hij");
    assert_eq!(url("zoom"), "https://example.zoom.us/j/123");
    assert_eq!(url("hangout"), "https://meet.google.com/xyz");
    assert_eq!(url("phone"), Value::Null);
    assert_eq!(url("none"), Value::Null);
    assert_eq!(url("linked"), "https://example.zoom.us/j/456?pwd=abc");
    // The call isn't also a reference; the other links are.
    let names = |id: &str| {
        event(id)["references"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["url"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("linked"),
        [
            "https://example.com/agenda",
            "https://meet.google.com/abc-defg-hij",
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting",
        ]
    );
    assert_eq!(url("location"), "https://meet.google.com/abc-defg-hij");
    assert_eq!(url("both"), "https://meet.google.com/xyz");
    assert_eq!(names("both"), ["https://example.zoom.us/j/456"]);
    assert_eq!(url("other"), Value::Null);
}

/// A Drive file id, as long as real ones.
const DOC: &str = "1AbCdEfGhIjKlMnOpQrStUvWxYz";

#[tokio::test]
async fn refers_to_attachments_and_links() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut event = timed("a", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    event["hangoutLink"] = "https://meet.google.com/abc-defg-hij".into();
    event["conferenceData"] = json!({
        "entryPoints": [{ "entryPointType": "video", "uri": "https://example.zoom.us/j/123" }],
    });
    event["attachments"] = json!([
        {
            "fileId": DOC,
            "fileUrl": format!("https://docs.google.com/document/d/{DOC}/edit"),
            "title": "Not used",
            "mimeType": "application/vnd.google-apps.document",
            "iconLink": "https://example.com/not-used.png",
        },
        // Not in Drive.
        { "fileUrl": "https://example.com/slides.pdf", "title": "Slides" },
    ]);
    event["description"] = format!(
        "Notes: <a href=\"https://docs.google.com/document/d/{DOC}/edit?usp=sharing\">doc</a>, \
         see https://bugzilla.mozilla.org/show_bug.cgi?id=5<br>\
         Join: <a href=\"https://example.zoom.us/j/123\">Zoom</a> or \
         https://MEET.google.com/abc-defg-hij#join. \
         Event: https://www.google.com/calendar/event?eid=a"
    )
    .into();
    event["location"] = "https://example.com/room, https://bugzilla.mozilla.org/5".into();
    mock_events(&google, vec![event], vec![]).await;
    add_calendar_source(&app, &account, false).await;

    let events = agenda(&app).await;
    let references: Vec<(String, String)> = events[0]["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["source"].as_str().unwrap().to_string(),
                r["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let reference = |source: &str, id: &str| (source.to_string(), id.to_string());
    assert_eq!(
        references,
        [
            // Attachments, then the description's links, then the location's,
            // each once, without the video calls or the event's own page.
            reference("google_drive", DOC),
            reference("web", "https://example.com/slides.pdf"),
            reference("bugzilla", "5"),
            reference("web", "https://example.com/room"),
        ]
    );
}

#[tokio::test]
async fn looks_up_attached_drive_files() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut event = timed("a", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    event["attachments"] = json!([{
        "fileId": DOC,
        "fileUrl": format!("https://docs.google.com/document/d/{DOC}/edit"),
        // The lookup's name wins.
        "title": "Not used",
    }]);
    mock_events(&google, vec![event], vec![]).await;
    Mock::given(method("GET"))
        .and(path(format!("/drive/v3/files/{DOC}")))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Plans",
            "webViewLink": format!("https://docs.google.com/document/d/{DOC}/edit"),
            "iconLink": "https://example.com/doc.png",
        })))
        .expect(1)
        .mount(&google)
        .await;
    add_calendar_source(&app, &account, false).await;

    let events = agenda(&app).await;
    assert_eq!(
        events[0]["references"],
        json!([{
            "source": "google_drive",
            "id": DOC,
            "name": "Plans",
            "url": format!("https://docs.google.com/document/d/{DOC}/edit"),
            "icon": "https://example.com/doc.png",
            "label": null,
        }])
    );
}

#[tokio::test]
async fn names_attached_files_no_account_can_see_by_their_titles() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let other = "0B1aBcDeFgHiJkLmNoPqRsTuV";
    let mut event = timed("a", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    event["attachments"] = json!([
        { "fileId": DOC, "title": "Plans", "iconLink": "https://example.com/doc.png" },
        // A blank title is none.
        { "fileId": other, "title": " " },
    ]);
    mock_events(&google, vec![event], vec![]).await;
    Mock::given(method("GET"))
        .and(path_regex("^/drive/v3/files/"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&google)
        .await;
    add_calendar_source(&app, &account, false).await;

    let events = agenda(&app).await;
    let names: Vec<(&str, &str)> = events[0]["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r["icon"].as_str().unwrap()))
        .collect();
    assert_eq!(
        names,
        [
            ("Plans", "https://example.com/doc.png"),
            (
                "Google Drive file",
                "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png"
            ),
        ]
    );
    let attachments: String = sqlx::query_scalar("SELECT attachments FROM agenda_events")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&attachments).unwrap(),
        json!({ DOC: { "name": "Plans", "icon": "https://example.com/doc.png" } })
    );
}

#[tokio::test]
async fn keeps_the_text_links_are_found_in() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut both = timed("both", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    both["description"] = "<a href=\"https://example.com/form\">Sign up</a>".into();
    both["location"] = "Room 1".into();
    let mut location = timed("location", "2026-01-05T11:00:00Z", "2026-01-05T12:00:00Z");
    location["location"] = "Room 2".into();
    let neither = timed("neither", "2026-01-05T13:00:00Z", "2026-01-05T14:00:00Z");
    mock_events(&google, vec![both, location, neither], vec![]).await;
    add_calendar_source(&app, &account, false).await;

    let texts: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT event_id, links_text FROM agenda_events ORDER BY event_id")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    let text = |id: &str, text: Option<&str>| (id.to_string(), text.map(str::to_string));
    assert_eq!(
        texts,
        [
            text(
                "both",
                Some("<a href=\"https://example.com/form\">Sign up</a>\nRoom 1")
            ),
            text("location", Some("Room 2")),
            text("neither", None),
        ]
    );
}

#[tokio::test]
async fn keeps_declined_events_to_hide_their_copies() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut declined = timed("declined", "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    declined["attendees"] =
        json!([{ "email": "me@example.com", "self": true, "responseStatus": "declined" }]);
    mock_events(&google, vec![declined], vec![]).await;
    let source = add_calendar_source(&app, &account, false).await;
    // Not listed, but stored.
    assert!(agenda(&app).await.is_empty());
    let stored: Vec<(String, String)> =
        sqlx::query_as("SELECT event_id, response FROM agenda_events WHERE source_id = ?1")
            .bind(&source)
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(stored, [("declined".to_string(), "declined".to_string())]);
}

#[tokio::test]
async fn fails_when_the_calendar_is_gone() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    Mock::given(method("GET"))
        .and(path("/calendar/v3/users/me/calendarList/work"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "error": { "code": 404, "message": "Not Found" },
        })))
        .mount(&google)
        .await;
    add_calendar_source(&app, &account, false).await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Google Calendar can't find the calendar; choose another in the source's settings"
    );
}

/// Mocks answering `event`'s invitation with exactly `body`, notifying the
/// other guests.
async fn mock_answer(google: &MockServer, event: &str, body: Value) {
    Mock::given(method("PATCH"))
        .and(path(format!("/calendar/v3/calendars/work/events/{event}")))
        .and(header("authorization", "Bearer access-token"))
        .and(query_param("sendUpdates", "all"))
        .and(body_json(body))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(google)
        .await;
}

async fn answer(app: &TestApp, source: &str, event: &str, body: Value) -> (StatusCode, Value) {
    app.request(
        Method::PUT,
        &format!("/api/agenda/{source}/{event}/response"),
        Some(body),
    )
    .await
}

/// An event the user is invited to as `email`, among other guests.
fn invited(id: &str, email: &str) -> Value {
    let mut event = timed(id, "2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    event["attendees"] = json!([
        { "email": "them@example.com", "responseStatus": "accepted" },
        { "email": email, "self": true, "responseStatus": "needsAction" },
    ]);
    event
}

#[tokio::test]
async fn answers_invitations_as_the_events_own_attendee() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut not_invited = timed("mine", "2026-01-05T11:00:00Z", "2026-01-05T12:00:00Z");
    not_invited["attendees"] =
        json!([{ "email": "them@example.com", "responseStatus": "accepted" }]);
    mock_events(
        &google,
        vec![
            invited("accept", "me@example.com"),
            invited("decline", "me@example.com"),
            // In a calendar shared with the user, as another address.
            invited("note", "team@example.com"),
            not_invited,
        ],
        vec![],
    )
    .await;
    let source = add_calendar_source(&app, &account, false).await;

    mock_answer(
        &google,
        "accept",
        json!({
            "attendeesOmitted": true,
            "attendees": [{ "email": "me@example.com", "responseStatus": "accepted" }],
        }),
    )
    .await;
    mock_answer(
        &google,
        "decline",
        json!({
            "attendeesOmitted": true,
            "attendees": [{ "email": "me@example.com", "responseStatus": "declined" }],
        }),
    )
    .await;
    mock_answer(
        &google,
        "note",
        json!({
            "attendeesOmitted": true,
            "attendees": [{
                "email": "team@example.com",
                "responseStatus": "declined",
                "comment": "On holiday",
            }],
        }),
    )
    .await;

    let (status, body) = answer(&app, &source, "accept", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = answer(&app, &source, "decline", json!({ "response": "declined" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = answer(
        &app,
        &source,
        "note",
        json!({ "response": "declined", "note": "On holiday" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // Not an attendee, so there's no answer to give.
    let (status, body) = answer(&app, &source, "mine", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body, json!({ "error": "you aren't invited to this event" }));
    let patches = google
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PATCH")
        .count();
    assert_eq!(patches, 3);
}

#[tokio::test]
async fn reports_failures_to_answer() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    mock_events(&google, vec![invited("a", "me@example.com")], vec![]).await;
    let source = add_calendar_source(&app, &account, false).await;
    Mock::given(method("PATCH"))
        .and(path("/calendar/v3/calendars/work/events/a"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": { "message": "Forbidden" },
        })))
        .mount(&google)
        .await;

    let (status, body) = answer(&app, &source, "a", json!({ "response": "accepted" })).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        body,
        json!({ "error": "Google Calendar returned 403 Forbidden: Forbidden" })
    );
}

#[tokio::test]
async fn marks_occurrences_of_recurring_events() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut weekly = timed(
        "weekly_20260105T090000Z",
        "2026-01-05T09:00:00Z",
        "2026-01-05T10:00:00Z",
    );
    weekly["recurringEventId"] = "weekly".into();
    mock_events(
        &google,
        vec![
            weekly,
            timed("once", "2026-01-05T11:00:00Z", "2026-01-05T12:00:00Z"),
        ],
        vec![],
    )
    .await;
    add_calendar_source(&app, &account, false).await;
    let events = agenda(&app).await;
    assert_eq!(events[0]["recurring"], true);
    assert_eq!(events[1]["recurring"], false);
}

/// A source of the calendar `work` with an occurrence of the recurring
/// event `weekly` hidden, then fetched again without it, its instances from
/// now answered with `instances`.
async fn hide_series_then_lose_it(google: &MockServer, instances: ResponseTemplate) -> TestApp {
    let app = google_app(google).await;
    let account = add_account(&app, google).await;
    mock_calendar(google).await;
    let mut weekly = timed(
        "weekly_20260105T090000Z",
        "2026-01-05T09:00:00Z",
        "2026-01-05T10:00:00Z",
    );
    weekly["recurringEventId"] = "weekly".into();
    let events =
        Answer::new(ResponseTemplate::new(200).set_body_json(json!({ "items": [weekly] })));
    Mock::given(method("GET"))
        .and(path("/calendar/v3/calendars/work/events"))
        .respond_with(events.clone())
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path("/calendar/v3/calendars/work/events/weekly/instances"))
        .and(header("authorization", "Bearer access-token"))
        .and(query_param("maxResults", "1"))
        .respond_with(instances)
        .mount(google)
        .await;
    let source = add_calendar_source(&app, &account, false).await;
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/agenda/{source}/weekly_20260105T090000Z/hide"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // While an occurrence is fetched, the series isn't asked about.
    app.refresh("default").await;
    assert!(instance_requests(google).await.is_empty());

    events.set(ResponseTemplate::new(200).set_body_json(json!({ "items": [] })));
    app.refresh("default").await;
    app
}

async fn instance_requests(google: &MockServer) -> Vec<wiremock::Request> {
    google
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path().ends_with("/instances"))
        .collect()
}

async fn hidden_uids(app: &TestApp) -> Vec<String> {
    app.get("/api/contexts/default/hidden-events")
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ical_uid"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_series_without_occurrences_from_now_has_ended() {
    let google = MockServer::start().await;
    let before = Utc::now() - Duration::seconds(1);
    let app = hide_series_then_lose_it(
        &google,
        ResponseTemplate::new(200).set_body_json(json!({ "items": [] })),
    )
    .await;
    assert!(hidden_uids(&app).await.is_empty());
    let requests = instance_requests(&google).await;
    assert_eq!(requests.len(), 1);
    let from = requests[0]
        .url
        .query_pairs()
        .find(|(key, _)| key == "timeMin")
        .map(|(_, value)| value.parse::<DateTime<Utc>>().unwrap())
        .unwrap();
    assert!(before <= from && from <= Utc::now());
}

#[tokio::test]
async fn a_series_with_occurrences_to_come_has_not_ended() {
    let google = MockServer::start().await;
    let next = timed(
        "weekly_20270104T090000Z",
        "2027-01-04T09:00:00Z",
        "2027-01-04T10:00:00Z",
    );
    let app = hide_series_then_lose_it(
        &google,
        ResponseTemplate::new(200).set_body_json(json!({ "items": [next] })),
    )
    .await;
    assert_eq!(
        hidden_uids(&app).await,
        ["weekly_20260105T090000Z@google.com"]
    );
    assert_eq!(instance_requests(&google).await.len(), 1);
}

#[tokio::test]
async fn a_deleted_series_has_ended() {
    let google = MockServer::start().await;
    let app = hide_series_then_lose_it(
        &google,
        ResponseTemplate::new(404).set_body_json(json!({
            "error": { "code": 404, "message": "Not Found" },
        })),
    )
    .await;
    assert!(hidden_uids(&app).await.is_empty());
    // The fetch is fine.
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
}

#[tokio::test]
async fn a_failed_series_check_keeps_the_hide() {
    let google = MockServer::start().await;
    let app = hide_series_then_lose_it(
        &google,
        ResponseTemplate::new(500).set_body_json(json!({
            "error": { "code": 500, "message": "Backend Error" },
        })),
    )
    .await;
    assert_eq!(
        hidden_uids(&app).await,
        ["weekly_20260105T090000Z@google.com"]
    );
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
}

#[tokio::test]
async fn stores_the_series_of_occurrences() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_calendar(&google).await;
    let mut weekly = timed(
        "weekly_20260105T090000Z",
        "2026-01-05T09:00:00Z",
        "2026-01-05T10:00:00Z",
    );
    weekly["recurringEventId"] = "weekly".into();
    mock_events(
        &google,
        vec![
            weekly,
            timed("once", "2026-01-05T11:00:00Z", "2026-01-05T12:00:00Z"),
        ],
        vec![],
    )
    .await;
    let source = add_calendar_source(&app, &account, false).await;
    let stored: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT event_id, series_id FROM agenda_events WHERE source_id = ?1 ORDER BY event_id",
    )
    .bind(&source)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        stored,
        [
            ("once".to_string(), None),
            (
                "weekly_20260105T090000Z".to_string(),
                Some("weekly".to_string())
            ),
        ]
    );
}
