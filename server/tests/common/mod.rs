#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tower::ServiceExt;
use wiremock::{Respond, ResponseTemplate};

use tributary::config::Config;
use tributary::sources::{
    Capabilities, EventResponse, Field, FieldKind, ItemKind, QuickAction, Registry, Source,
    SourceEntry, SourceError, SourceEvent, SourceItem, SourceJob, SourceType,
};
use tributary::{Workspace, api, db};

/// A source whose results are controlled by the test.
pub struct TestSource {
    result: Mutex<Result<Vec<SourceItem>, String>>,
    /// Fetched along with the items, unless fetching fails.
    events: Mutex<Vec<SourceEvent>>,
    /// Fetched along with the items, unless fetching fails.
    jobs: Mutex<Vec<SourceJob>>,
    /// Fetched along with the items, unless fetching fails.
    warnings: Mutex<Vec<String>>,
    fetches: AtomicUsize,
    /// Fetches wait while this is set, like a request on a dead connection.
    hang: AtomicBool,
    /// Fetches panic.
    panic: AtomicBool,
    /// `(item, action)` for each quick action performed.
    performed: Mutex<Vec<(String, String)>>,
    perform_error: Mutex<Option<String>>,
    /// `(event, response, note)` for each invitation answered.
    responses: Mutex<Vec<(String, EventResponse, Option<String>)>>,
    /// `(item, date)` for each due or scheduled date changed.
    dates_set: Mutex<Vec<(String, Option<NaiveDate>)>>,
    date_error: Mutex<Option<String>>,
    /// Items can't hold due or scheduled dates.
    holds_no_dates: AtomicBool,
    /// `(item, title)` for each item renamed.
    renamed: Mutex<Vec<(String, String)>>,
    /// What `series_ended` answers for each series (else that it hasn't).
    series_ended: Mutex<HashMap<String, Result<bool, String>>>,
    /// The series `series_ended` was asked about, in order.
    series_checked: Mutex<Vec<String>>,
}

impl TestSource {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(Ok(Vec::new())),
            events: Mutex::new(Vec::new()),
            jobs: Mutex::new(Vec::new()),
            warnings: Mutex::new(Vec::new()),
            fetches: AtomicUsize::new(0),
            hang: AtomicBool::new(false),
            panic: AtomicBool::new(false),
            performed: Mutex::new(Vec::new()),
            perform_error: Mutex::new(None),
            responses: Mutex::new(Vec::new()),
            dates_set: Mutex::new(Vec::new()),
            date_error: Mutex::new(None),
            holds_no_dates: AtomicBool::new(false),
            renamed: Mutex::new(Vec::new()),
            series_ended: Mutex::new(HashMap::new()),
            series_checked: Mutex::new(Vec::new()),
        })
    }

    pub fn set_items(&self, items: Vec<SourceItem>) {
        *self.result.lock().unwrap() = Ok(items);
    }

    pub fn set_events(&self, events: Vec<SourceEvent>) {
        *self.events.lock().unwrap() = events;
    }

    pub fn set_jobs(&self, jobs: Vec<SourceJob>) {
        *self.jobs.lock().unwrap() = jobs;
    }

    pub fn set_warnings(&self, warnings: &[&str]) {
        *self.warnings.lock().unwrap() = warnings.iter().map(|w| w.to_string()).collect();
    }

    pub fn set_error(&self, error: &str) {
        *self.result.lock().unwrap() = Err(error.to_string());
    }

    /// Makes fetches wait until this is turned off again, when those waiting
    /// finish.
    pub fn set_hang(&self, hang: bool) {
        self.hang.store(hang, Ordering::SeqCst);
    }

    /// Makes fetches panic, or stop panicking.
    pub fn set_panic(&self, panic: bool) {
        self.panic.store(panic, Ordering::SeqCst);
    }

    pub fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }

    pub fn performed(&self) -> Vec<(String, String)> {
        self.performed.lock().unwrap().clone()
    }

    pub fn responses(&self) -> Vec<(String, EventResponse, Option<String>)> {
        self.responses.lock().unwrap().clone()
    }

    pub fn set_perform_error(&self, error: &str) {
        *self.perform_error.lock().unwrap() = Some(error.to_string());
    }

    /// The due and scheduled dates changed, in order (only for `test-dates`
    /// sources, whose type can).
    pub fn dates_set(&self) -> Vec<(String, Option<NaiveDate>)> {
        self.dates_set.lock().unwrap().clone()
    }

    pub fn set_date_error(&self, error: &str) {
        *self.date_error.lock().unwrap() = Some(error.to_string());
    }

    /// Makes items unable to hold due or scheduled dates, or able to again.
    pub fn set_holds_no_dates(&self, holds_no_dates: bool) {
        self.holds_no_dates.store(holds_no_dates, Ordering::SeqCst);
    }

    /// The items renamed, in order (only for `test-rename` sources, whose type
    /// can).
    pub fn renamed(&self) -> Vec<(String, String)> {
        self.renamed.lock().unwrap().clone()
    }

    /// Sets whether a series has ended, or the error asking about it fails
    /// with.
    pub fn set_series_ended(&self, series_id: &str, ended: Result<bool, &str>) {
        self.series_ended
            .lock()
            .unwrap()
            .insert(series_id.to_string(), ended.map_err(str::to_string));
    }

    /// The series asked about whether they've ended, in order.
    pub fn series_checked(&self) -> Vec<String> {
        self.series_checked.lock().unwrap().clone()
    }

    /// Records a due or scheduled date change and applies it to the item,
    /// returning whether it can hold one, or fails if told to.
    fn set_date(
        &self,
        item_id: &str,
        date: Option<NaiveDate>,
        field: fn(&mut SourceItem) -> &mut Option<NaiveDate>,
    ) -> Result<bool, SourceError> {
        if let Some(error) = self.date_error.lock().unwrap().clone() {
            return Err(SourceError::Message(error));
        }
        if self.holds_no_dates.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.dates_set
            .lock()
            .unwrap()
            .push((item_id.to_string(), date));
        if let Ok(items) = &mut *self.result.lock().unwrap() {
            for item in items.iter_mut().filter(|item| item.id == item_id) {
                *field(item) = date;
            }
        }
        Ok(true)
    }
}

#[async_trait]
impl Source for TestSource {
    fn icon(&self) -> String {
        "symbol:science".to_string()
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        while self.hang.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if self.panic.load(Ordering::SeqCst) {
            panic!("test source panicked");
        }
        let items = self
            .result
            .lock()
            .unwrap()
            .clone()
            .map_err(SourceError::Message)?;
        let events = self.events.lock().unwrap().clone();
        let jobs = self.jobs.lock().unwrap().clone();
        let warnings = self.warnings.lock().unwrap().clone();
        Ok(items
            .into_iter()
            .map(SourceEntry::Item)
            .chain(events.into_iter().map(SourceEntry::Event))
            .chain(jobs.into_iter().map(SourceEntry::Job))
            .chain(warnings.into_iter().map(SourceEntry::Warning))
            .collect())
    }

    /// Records the action and, like completing a task, removes the item.
    async fn perform(&self, item_id: &str, action: &str) -> Result<(), SourceError> {
        if let Some(error) = self.perform_error.lock().unwrap().clone() {
            return Err(SourceError::Message(error));
        }
        self.performed
            .lock()
            .unwrap()
            .push((item_id.to_string(), action.to_string()));
        if let Ok(items) = &mut *self.result.lock().unwrap() {
            items.retain(|item| item.id != item_id);
        }
        Ok(())
    }

    /// Records the answer and applies it to the event.
    async fn respond(
        &self,
        event_id: &str,
        response: EventResponse,
        note: Option<&str>,
    ) -> Result<(), SourceError> {
        self.responses.lock().unwrap().push((
            event_id.to_string(),
            response,
            note.map(str::to_string),
        ));
        for event in &mut *self.events.lock().unwrap() {
            if event.id == event_id {
                event.response = response;
            }
        }
        Ok(())
    }

    async fn series_ended(&self, series_id: &str) -> Result<bool, SourceError> {
        self.series_checked
            .lock()
            .unwrap()
            .push(series_id.to_string());
        let ended = self.series_ended.lock().unwrap().get(series_id).cloned();
        ended.unwrap_or(Ok(false)).map_err(SourceError::Message)
    }

    /// Adds an item with the title as its id, last changed on 1 January.
    async fn create(
        &self,
        title: &str,
        _description: Option<&str>,
        due: Option<NaiveDate>,
        scheduled: Option<NaiveDate>,
    ) -> Result<String, SourceError> {
        if let Ok(items) = &mut *self.result.lock().unwrap() {
            items.push(SourceItem {
                due,
                scheduled,
                ..item(title, 1, None)
            });
        }
        Ok(title.to_string())
    }

    /// Records the new title and gives it to the item.
    async fn rename(
        &self,
        item_id: &str,
        title: &str,
        _description: Option<&str>,
    ) -> Result<(), SourceError> {
        self.renamed
            .lock()
            .unwrap()
            .push((item_id.to_string(), title.to_string()));
        if let Ok(items) = &mut *self.result.lock().unwrap() {
            for item in items.iter_mut().filter(|item| item.id == item_id) {
                item.title = title.into();
            }
        }
        Ok(())
    }

    async fn set_due(&self, item_id: &str, due: Option<NaiveDate>) -> Result<bool, SourceError> {
        self.set_date(item_id, due, |item| &mut item.due)
    }

    async fn set_scheduled(
        &self,
        item_id: &str,
        scheduled: Option<NaiveDate>,
    ) -> Result<bool, SourceError> {
        self.set_date(item_id, scheduled, |item| &mut item.scheduled)
    }
}

pub fn time(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap()
}

pub fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
}

pub fn item(id: &str, modified: u32, due: Option<u32>) -> SourceItem {
    SourceItem {
        editable_description: None,
        links_text: None,
        id: id.to_string(),
        kind: ItemKind::Task,
        title: format!("Item {id}").into(),
        url: format!("https://example.com/{id}"),
        icon: None,
        modified: time(modified),
        created: None,
        description: None,
        due: due.map(date),
        actions: Vec::new(),
        scheduled: None,
        due_from: None,
        author_active: None,
        references: Vec::new(),
        link: None,
        context: None,
    }
}

/// An item offering a `done` quick action.
pub fn item_with_action(id: &str, modified: u32) -> SourceItem {
    SourceItem {
        actions: vec![QuickAction {
            id: "done".to_string(),
            label: "Done".to_string(),
            icon: "symbol:check".to_string(),
            url: None,
        }],
        ..item(id, modified, None)
    }
}

type TestSources = Arc<Mutex<HashMap<String, Arc<TestSource>>>>;

/// A source type (`test`, `test-events` for an unlisted events-only one,
/// `test-dates` for an unlisted one that can edit due and scheduled dates,
/// `test-create` for an unlisted one that can create items, or `test-rename`
/// for an unlisted one that can rename them) whose config is `{ "key": "<name>" }`. Each key gets its own [`TestSource`],
/// shared between builds (and both types) so tests can control it.
fn test_source_type(id: &str, name: &str, sources: TestSources) -> SourceType {
    SourceType::new(
        id,
        name,
        vec![Field {
            key: "key",
            label: "Key",
            kind: FieldKind::Text,
            required: true,
            placeholder: None,
            help: None,
            provider: None,
            shown_when: None,
        }],
        move |config, _| {
            let key = config["key"].as_str().unwrap().to_string();
            let source = sources
                .lock()
                .unwrap()
                .entry(key)
                .or_insert_with(TestSource::new)
                .clone();
            Ok(source as Arc<dyn Source>)
        },
    )
    .with_requested("Tested")
}

pub struct TestApp {
    pub router: Router,
    pub workspace: Arc<Workspace>,
    pub pool: SqlitePool,
    test_sources: TestSources,
    /// Test source key to source id.
    ids: Mutex<HashMap<String, String>>,
}

/// Starts an app with long polling intervals, so sources only fetch when
/// added or refreshed.
pub async fn start() -> TestApp {
    start_polling("1h", "1h").await
}

/// Starts an app polling at the given intervals (humantime strings).
pub async fn start_polling(active: &str, idle: &str) -> TestApp {
    start_with(
        &format!("[polling]\nactive = \"{active}\"\nidle = \"{idle}\"\n"),
        db::connect_in_memory().await.unwrap(),
    )
    .await
}

/// Starts an app with the given server config and database.
pub async fn start_with(toml: &str, pool: SqlitePool) -> TestApp {
    start_with_config(Config::from_toml(toml).unwrap(), pool).await
}

/// Starts an app with the given server config and database.
pub async fn start_with_config(config: Config, pool: SqlitePool) -> TestApp {
    start_with_sources(config, pool, TestSources::default()).await
}

/// Starts an app with the given server config, database and test sources.
async fn start_with_sources(
    config: Config,
    pool: SqlitePool,
    test_sources: TestSources,
) -> TestApp {
    let mut registry = Registry::builtin();
    registry.register(test_source_type("test", "Test", test_sources.clone()));
    registry.register(
        test_source_type("test-events", "Test events", test_sources.clone())
            .events_only()
            .unlisted(),
    );
    registry.register(
        test_source_type("test-dates", "Test dates", test_sources.clone())
            .with_capabilities(Capabilities::EDIT_DUE | Capabilities::EDIT_SCHEDULED)
            .unlisted(),
    );
    registry.register(
        test_source_type("test-create", "Test create", test_sources.clone())
            .with_capabilities(Capabilities::CREATE)
            .unlisted(),
    );
    registry.register(
        test_source_type("test-rename", "Test rename", test_sources.clone())
            .with_capabilities(Capabilities::RENAME)
            .unlisted(),
    );

    let workspace = Workspace::start(config, pool.clone(), registry)
        .await
        .unwrap();
    let router = api::router(workspace.clone());
    TestApp {
        router,
        workspace,
        pool,
        test_sources,
        ids: Mutex::new(HashMap::new()),
    }
}

impl TestApp {
    /// Stops the app and starts it again with the given server config, on
    /// the same database and with the same test sources.
    pub async fn restart(self, toml: &str) -> TestApp {
        let TestApp {
            router,
            workspace,
            pool,
            test_sources,
            ids,
        } = self;
        drop(router);
        drop(workspace);
        let app = start_with_sources(Config::from_toml(toml).unwrap(), pool, test_sources).await;
        *app.ids.lock().unwrap() = ids.into_inner().unwrap();
        app
    }

    /// The test source with the given key.
    pub fn source(&self, key: &str) -> Arc<TestSource> {
        self.test_sources.lock().unwrap()[key].clone()
    }

    pub fn source_exists(&self, key: &str) -> bool {
        self.test_sources.lock().unwrap().contains_key(key)
    }

    /// The id of the source created for a test source key.
    pub fn id(&self, key: &str) -> String {
        self.ids.lock().unwrap()[key].clone()
    }

    pub async fn add_context(&self, id: &str) {
        let (status, body) = self
            .request(
                Method::POST,
                "/api/contexts",
                Some(json!({ "id": id, "name": id.to_uppercase() })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    /// Adds a test source in `context`, returning its id.
    pub async fn add_source(&self, key: &str, context: &str) -> String {
        self.add_source_of_type("test", key, &[context]).await
    }

    /// Adds a test source in each of `contexts`, returning its id.
    pub async fn add_shared_source(&self, key: &str, contexts: &[&str]) -> String {
        self.add_source_of_type("test", key, contexts).await
    }

    /// Adds an events-only test source in `context`, returning its id.
    pub async fn add_events_source(&self, key: &str, context: &str) -> String {
        self.add_source_of_type("test-events", key, &[context])
            .await
    }

    /// Adds a test source in `context` whose type can edit due and scheduled
    /// dates, returning its id.
    pub async fn add_dates_source(&self, key: &str, context: &str) -> String {
        self.add_source_of_type("test-dates", key, &[context]).await
    }

    /// Adds a test source in `context` whose type can rename items, returning
    /// its id.
    pub async fn add_rename_source(&self, key: &str, context: &str) -> String {
        self.add_source_of_type("test-rename", key, &[context])
            .await
    }

    async fn add_source_of_type(&self, kind: &str, key: &str, contexts: &[&str]) -> String {
        let (status, body) = self
            .request(
                Method::POST,
                "/api/sources",
                Some(json!({
                    "type": kind,
                    "name": format!("Source {key}"),
                    "contexts": contexts,
                    "config": { "key": key },
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["id"].as_str().unwrap().to_string();
        self.ids.lock().unwrap().insert(key.to_string(), id.clone());
        id
    }

    pub async fn request(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(body) => {
                request = request.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    pub async fn get(&self, uri: &str) -> Value {
        let (status, value) = self.request(Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::OK, "GET {uri}: {value}");
        value
    }

    pub async fn refresh(&self, context: &str) {
        let (status, _) = self
            .request(
                Method::POST,
                &format!("/api/contexts/{context}/refresh"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    /// Claims a context's notifications, as a browser showing it does. The
    /// first claim only starts watching it: claim once before adding the
    /// sources whose notifications a test checks.
    pub async fn claim(&self, context: &str) -> Vec<Value> {
        let path = format!("/api/contexts/{context}/notifications/claim");
        let (status, body) = self.request(Method::POST, &path, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array().unwrap().clone()
    }

    /// The items of the groups returned by a list endpoint, in order.
    pub async fn items_at(&self, uri: &str) -> Value {
        self.get(uri)
            .await
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["items"].as_array().unwrap().clone())
            .collect()
    }

    /// The items of a context's (unsnoozed) groups, in order.
    pub async fn items(&self, context: &str) -> Value {
        self.items_at(&format!("/api/contexts/{context}/items"))
            .await
    }

    /// The id of the group of an item of a source in one context.
    pub async fn group(&self, source_id: &str, item_id: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT m.group_id FROM items i
             JOIN source_contexts sc ON sc.source_id = i.source_id
             JOIN group_members m ON m.context_id = sc.context_id AND m.url = i.url
             WHERE i.source_id = ?1 AND i.item_id = ?2",
        )
        .bind(source_id)
        .bind(item_id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The id of the group in `context` of a source's item.
    pub async fn group_in(&self, context: &str, source_id: &str, item_id: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT m.group_id FROM items i
             JOIN group_members m ON m.context_id = ?1 AND m.url = i.url
             WHERE i.source_id = ?2 AND i.item_id = ?3",
        )
        .bind(context)
        .bind(source_id)
        .bind(item_id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The user's dates stored for the item with this URL: its due date,
    /// whether that's cleared, and its scheduled date.
    pub async fn user_dates(&self, url: &str) -> (Option<String>, bool, Option<String>) {
        sqlx::query_as("SELECT due, due_cleared, scheduled FROM item_dates WHERE url = ?1")
            .bind(url)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
            .unwrap_or_default()
    }

    /// The stored context of an item, from any source.
    pub async fn context(&self, item_id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT context FROM items WHERE item_id = ?1")
            .bind(item_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Ids (`source key/item`) of the items of the groups returned by a list
    /// endpoint.
    pub async fn ids(&self, uri: &str) -> Vec<String> {
        let keys: HashMap<String, String> = self
            .ids
            .lock()
            .unwrap()
            .iter()
            .map(|(key, id)| (id.clone(), key.clone()))
            .collect();
        self.items_at(uri)
            .await
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let source = i["source_id"].as_str().unwrap();
                format!(
                    "{}/{}",
                    keys.get(source).map(String::as_str).unwrap_or(source),
                    i["id"].as_str().unwrap()
                )
            })
            .collect()
    }
}

/// Polls until `condition` is true, panicking after a timeout.
pub async fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A wiremock response that the test can change with `set`.
#[derive(Clone)]
pub struct Answer(Arc<Mutex<ResponseTemplate>>);

impl Answer {
    pub fn new(response: ResponseTemplate) -> Self {
        Self(Arc::new(Mutex::new(response)))
    }

    pub fn set(&self, response: ResponseTemplate) {
        *self.0.lock().unwrap() = response;
    }
}

impl Respond for Answer {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        self.0.lock().unwrap().clone()
    }
}
