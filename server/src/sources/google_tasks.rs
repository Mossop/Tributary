//! Lists incomplete tasks from one or all of a Google account's task lists.

use std::sync::Arc;

use anyhow::{Context as _, anyhow};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::Deserialize;
use serde_json::Value;

use super::{
    Capabilities, Field, FieldKind, FieldOption, ItemKind, QuickAction, Source, SourceContext,
    SourceError, SourceItem, SourceType, references,
};
use crate::accounts::{self, Accounts, GOOGLE};
use crate::google;
use crate::mcp::Mcp;

const ICON: &str = "https://www.gstatic.com/images/branding/product/1x/tasks_48dp.png";
/// Read and write access; writing is needed to complete tasks.
const SCOPE: &str = "https://www.googleapis.com/auth/tasks";
const COMPLETE: &str = "complete";
const DELETE: &str = "delete";
/// The `list` value meaning every list.
pub const ALL_LISTS: &str = "*";
/// The id the Tasks API accepts for the account's default list, which
/// sources showing every list create tasks in.
const DEFAULT_LIST: &str = "@default";
const TASKS_URL: &str = "https://tasks.google.com/";

#[derive(Debug, Clone, Deserialize)]
pub struct GoogleTasksConfig {
    pub account: String,
    pub list: String,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "google-tasks",
        "Google Tasks",
        vec![
            Field {
                key: "account",
                label: "Google account",
                kind: FieldKind::Account,
                required: true,
                placeholder: None,
                help: None,
                provider: Some(GOOGLE),
                shown_when: None,
            },
            Field {
                key: "list",
                label: "Task list",
                kind: FieldKind::Select,
                required: true,
                placeholder: None,
                help: None,
                provider: None,
                shown_when: None,
            },
        ],
        |config, context| {
            let config: GoogleTasksConfig = serde_json::from_value(config.clone())?;
            Ok(Arc::new(GoogleTasksSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_scope(GOOGLE, SCOPE)
    .without_created()
    .with_capabilities(
        Capabilities::EDIT_DUE
            | Capabilities::CREATE
            | Capabilities::RENAME
            | Capabilities::EDIT_SCHEDULED,
    )
    .with_options(|_, config, context| {
        Box::pin(async move {
            let Some(account) = config.get("account").and_then(Value::as_str) else {
                return Ok(Vec::new());
            };
            let client = TasksClient::new(&context, account.to_string())?;
            let token = client.accounts.access_token(&client.account).await?;
            let mut options = vec![FieldOption {
                value: ALL_LISTS.to_string(),
                label: "All lists".to_string(),
            }];
            options.extend(
                client
                    .lists(&token)
                    .await?
                    .into_iter()
                    .map(|list| FieldOption {
                        value: list.id,
                        label: list.title,
                    }),
            );
            Ok(options)
        })
    })
}

#[derive(Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    items: Vec<T>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct TaskList {
    id: String,
    title: String,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    status: Option<String>,
    /// Tasks' `due` is only the day they're scheduled for, except for
    /// assigned tasks, which can't have deadlines, so they're due then.
    #[serde(default)]
    due: Option<DateTime<Utc>>,
    /// The deadline isn't in Google's published schema.
    #[serde(default)]
    deadline: Option<Deadline>,
    updated: DateTime<Utc>,
    #[serde(rename = "webViewLink", default)]
    web_view_link: Option<String>,
    #[serde(default)]
    deleted: bool,
    /// Present on tasks assigned from a Doc or a Chat space.
    #[serde(rename = "assignmentInfo", default)]
    assignment_info: Option<AssignmentInfo>,
}

#[derive(Deserialize)]
struct AssignmentInfo {
    /// Where the task was assigned, e.g. the comment in the Doc.
    #[serde(rename = "linkToTask", default)]
    link_to_task: Option<String>,
}

#[derive(Deserialize)]
struct Deadline {
    date: DeadlineDate,
}

#[derive(Deserialize)]
struct DeadlineDate {
    year: i32,
    month: u32,
    day: u32,
}

impl Task {
    /// The item for a task in list `list_id` of `email`'s tasks. `list_title`
    /// is given when showing every list.
    fn into_item(self, email: &str, list_id: &str, list_title: Option<&str>) -> SourceItem {
        let notes = self.notes.filter(|n| !n.trim().is_empty());
        // As they are, even when not shown.
        let editable_description = notes.clone();
        let assigned_at = self
            .assignment_info
            .as_ref()
            .and_then(|a| a.link_to_task.as_deref());
        // Where an assigned task was assigned, e.g. a Doc, is what it's about.
        let mut refs = vec![references::google_task(&self.id)];
        let text = format!(
            "{}\n{}\n{}",
            assigned_at.unwrap_or_default(),
            self.title,
            notes.as_deref().unwrap_or_default()
        );
        for reference in references::in_text(&text) {
            references::push(&mut refs, reference);
        }
        // Notes that are only links would repeat the references.
        let notes = notes.filter(|n| !references::only_links(n));
        let description = match (list_title, notes.as_deref()) {
            (Some(list), Some(notes)) => Some(format!("{list} · {notes}")),
            (Some(list), None) => Some(list.to_string()),
            (None, notes) => notes.map(str::to_string),
        };
        let title = if self.title.trim().is_empty() {
            "(No title)".to_string()
        } else {
            self.title
        };
        let mut context = if self.assignment_info.is_some() {
            format!("The user was assigned a task \"{title}\" in a document or chat space")
        } else {
            let mut context = format!("The user has a task \"{title}\"");
            if let Some(list) = list_title {
                context.push_str(&format!(" in their list \"{list}\""));
            }
            context
        };
        if let Some(notes) = &notes {
            context.push_str(&format!(": {notes}"));
        }
        // The URL identifies the item, so one without a link of its own gets a
        // fragment to tell it apart from other tasks.
        let url = self
            .web_view_link
            .unwrap_or_else(|| format!("{TASKS_URL}#{}", self.id));
        let (date, scheduled) = match &self.assignment_info {
            // Assigned tasks can't have deadlines, so they're due on their
            // due date, and aren't scheduled.
            Some(_) => (self.due.map(|due| due.date_naive()), None),
            None => (
                self.deadline
                    .and_then(|d| NaiveDate::from_ymd_opt(d.date.year, d.date.month, d.date.day)),
                self.due.map(|due| due.date_naive()),
            ),
        };
        // Assigned tasks open where they were assigned.
        let link = self
            .assignment_info
            .and_then(|a| a.link_to_task)
            .unwrap_or_else(|| url.clone());
        SourceItem {
            // Completing a task needs its list.
            id: format!("{list_id}/{}", self.id),
            kind: ItemKind::Task,
            title: title.into(),
            link: Some(google::account_chooser(email, &link)),
            url,
            icon: None,
            modified: self.updated,
            // The Tasks API doesn't say when tasks were created.
            created: None,
            description: description.map(Into::into),
            due: date.map(midday),
            scheduled: scheduled.map(midday),
            actions: vec![
                QuickAction {
                    id: COMPLETE.to_string(),
                    label: "Mark complete".to_string(),
                    icon: "symbol:check_circle".to_string(),
                    url: None,
                },
                QuickAction {
                    id: DELETE.to_string(),
                    label: "Delete".to_string(),
                    icon: "symbol:delete".to_string(),
                    url: None,
                },
            ],
            due_from: None,
            references: refs,
            context: Some(context),
            editable_description,
        }
    }
}

/// Deadlines and due dates are dates. Midday UTC is that date in practically
/// every time zone.
fn midday(date: NaiveDate) -> DateTime<Utc> {
    date.and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
        .and_utc()
}

/// A date as the REST API's `due` field takes it.
fn due_field(date: NaiveDate) -> String {
    format!("{date}T00:00:00.000Z")
}

/// Calls the Tasks API as an account.
struct TasksClient {
    accounts: Arc<Accounts>,
    account: String,
    http: reqwest::Client,
    api_url: String,
    mcp_url: String,
}

impl TasksClient {
    fn new(context: &SourceContext, account: String) -> anyhow::Result<Self> {
        let google = context
            .accounts
            .google()
            .ok_or_else(|| anyhow!("Google isn't configured on the server"))?;
        Ok(Self {
            accounts: context.accounts.clone(),
            account,
            http: google.http().clone(),
            api_url: google
                .config
                .tasks_api_url
                .trim_end_matches('/')
                .to_string(),
            mcp_url: google.config.tasks_mcp_url.clone(),
        })
    }

    /// Fetches every page of a list endpoint.
    async fn get_all<T: serde::de::DeserializeOwned>(
        &self,
        token: &str,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<Vec<T>> {
        let mut items = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut request = self
                .http
                .get(format!("{}{path}", self.api_url))
                .bearer_auth(token)
                .query(query)
                .query(&[("maxResults", "100")]);
            if let Some(page_token) = &page_token {
                request = request.query(&[("pageToken", page_token)]);
            }
            let response = request.send().await?;
            let status = response.status();
            if !status.is_success() {
                let body: Value = response.json().await.unwrap_or_default();
                let message = body["error"]["message"].as_str().unwrap_or_default();
                return Err(anyhow!("Google Tasks returned {status}: {message}"));
            }
            let page: Page<T> = response
                .json()
                .await
                .context("unexpected response from Google Tasks")?;
            items.extend(page.items);
            match page.next_page_token {
                Some(next) => page_token = Some(next),
                None => return Ok(items),
            }
        }
    }

    async fn lists(&self, token: &str) -> anyhow::Result<Vec<TaskList>> {
        self.get_all(token, "/users/@me/lists", &[]).await
    }

    async fn task(&self, token: &str, list: &str, task: &str) -> anyhow::Result<Task> {
        let response = self
            .http
            .get(format!(
                "{}/lists/{}/tasks/{}",
                self.api_url,
                urlencode(list),
                urlencode(task)
            ))
            .bearer_auth(token)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Tasks returned {status}: {message}"));
        }
        response
            .json()
            .await
            .context("unexpected response from Google Tasks")
    }

    /// Changes the fields of a task given in `patch`.
    async fn patch(&self, token: &str, list: &str, task: &str, patch: Value) -> anyhow::Result<()> {
        let response = self
            .http
            .patch(format!(
                "{}/lists/{}/tasks/{}",
                self.api_url,
                urlencode(list),
                urlencode(task)
            ))
            .bearer_auth(token)
            .json(&patch)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Tasks returned {status}: {message}"));
        }
        Ok(())
    }

    /// Deletes a task.
    async fn delete(&self, token: &str, list: &str, task: &str) -> anyhow::Result<()> {
        let response = self
            .http
            .delete(format!(
                "{}/lists/{}/tasks/{}",
                self.api_url,
                urlencode(list),
                urlencode(task)
            ))
            .bearer_auth(token)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Tasks returned {status}: {message}"));
        }
        Ok(())
    }

    /// Creates a task titled `title` in `list`, with `notes` and scheduled
    /// for `due` if given, returning its id.
    async fn insert(
        &self,
        token: &str,
        list: &str,
        title: &str,
        notes: Option<&str>,
        due: Option<NaiveDate>,
    ) -> anyhow::Result<String> {
        let mut task = serde_json::json!({ "title": title });
        if let Some(notes) = notes {
            task["notes"] = notes.into();
        }
        if let Some(due) = due {
            task["due"] = due_field(due).into();
        }
        let response = self
            .http
            .post(format!("{}/lists/{}/tasks", self.api_url, urlencode(list)))
            .bearer_auth(token)
            .json(&task)
            .send()
            .await?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or_default();
        if !status.is_success() {
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Tasks returned {status}: {message}"));
        }
        body["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("unexpected response from Google Tasks"))
    }

    /// Sets or, with `None`, removes a task's deadline. The REST API ignores
    /// changes to deadlines, but the MCP server's `update_task` makes them.
    async fn set_deadline(
        &self,
        token: &str,
        task: &str,
        deadline: Option<NaiveDate>,
    ) -> anyhow::Result<()> {
        let task = web_id(task)?;
        let mcp = Mcp::connect(self.http.clone(), &self.mcp_url, token)
            .await
            .context("couldn't connect to the Google Tasks MCP server")?;
        mcp.call_tool(
            "update_task",
            serde_json::json!({
                "taskId": task,
                "deadlineDate": deadline.map(|d| d.to_string()).unwrap_or_default(),
                "timeZone": "UTC",
            }),
        )
        .await
        .context("couldn't change the task's deadline")?;
        Ok(())
    }

    async fn tasks(&self, token: &str, list: &str) -> anyhow::Result<Vec<Task>> {
        let path = format!("/lists/{}/tasks", urlencode(list));
        let tasks: Vec<Task> = self
            .get_all(
                token,
                &path,
                // Tasks assigned from a Doc or a Chat space are left out
                // unless asked for.
                &[
                    ("showCompleted", "false"),
                    ("showHidden", "false"),
                    ("showAssigned", "true"),
                ],
            )
            .await?;
        Ok(tasks
            .into_iter()
            .filter(|t| !t.deleted && t.status.as_deref() != Some("completed"))
            .collect())
    }
}

/// The id the MCP server and web links use for the REST API's task `id`,
/// which is it base64 encoded.
fn web_id(id: &str) -> anyhow::Result<String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(id.trim_end_matches('='))
        .with_context(|| format!("unexpected task id `{id}`"))?;
    String::from_utf8(bytes).with_context(|| format!("unexpected task id `{id}`"))
}

fn urlencode(segment: &str) -> String {
    let mut url = reqwest::Url::parse("http://x/").unwrap();
    url.path_segments_mut().unwrap().push(segment);
    url.path()[1..].to_string()
}

pub struct GoogleTasksSource {
    client: TasksClient,
    list: String,
}

impl GoogleTasksSource {
    pub fn new(context: &SourceContext, config: GoogleTasksConfig) -> anyhow::Result<Self> {
        Ok(Self {
            client: TasksClient::new(context, config.account)?,
            list: config.list,
        })
    }

    async fn items(&self) -> anyhow::Result<Vec<SourceItem>> {
        let client = &self.client;
        let token = client.accounts.access_token(&client.account).await?;
        let account = accounts::get_account(client.accounts.pool(), &client.account)
            .await?
            .ok_or_else(|| anyhow!("unknown account `{}`", client.account))?;
        let email = account.name.as_str();
        if self.list != ALL_LISTS {
            let tasks = client.tasks(&token, &self.list).await?;
            return Ok(tasks
                .into_iter()
                .map(|t| t.into_item(email, &self.list, None))
                .collect());
        }
        let mut items = Vec::new();
        for list in client.lists(&token).await? {
            let tasks = client.tasks(&token, &list.id).await?;
            items.extend(
                tasks
                    .into_iter()
                    .map(|t| t.into_item(email, &list.id, Some(&list.title))),
            );
        }
        Ok(items)
    }

    /// Changes the fields of the task `item_id` given in `patch`.
    async fn patch(&self, item_id: &str, patch: Value) -> anyhow::Result<()> {
        let (list, task) = item_id
            .split_once('/')
            .ok_or_else(|| anyhow!("unknown task `{item_id}`"))?;
        let client = &self.client;
        let token = client.accounts.access_token(&client.account).await?;
        client.patch(&token, list, task, patch).await
    }

    /// Sets or, with `None`, removes the deadline of the task `item_id`, or
    /// its due date if it was assigned from a Doc or a Chat space, as those
    /// can't have deadlines.
    async fn set_date(&self, item_id: &str, date: Option<NaiveDate>) -> anyhow::Result<()> {
        let (list, task) = item_id
            .split_once('/')
            .ok_or_else(|| anyhow!("unknown task `{item_id}`"))?;
        let client = &self.client;
        let token = client.accounts.access_token(&client.account).await?;
        if client
            .task(&token, list, task)
            .await?
            .assignment_info
            .is_some()
        {
            // Unlike deadlines, the REST API changes due dates.
            let due = date.map(due_field);
            return client
                .patch(&token, list, task, serde_json::json!({ "due": due }))
                .await;
        }
        client.set_deadline(&token, task, date).await
    }

    /// Sets or, with `None`, removes the day the task `item_id` is scheduled
    /// for, its due date. Returns false, changing nothing, if it was assigned
    /// from a Doc or a Chat space, as its due date is its deadline.
    async fn schedule(&self, item_id: &str, date: Option<NaiveDate>) -> anyhow::Result<bool> {
        let (list, task) = item_id
            .split_once('/')
            .ok_or_else(|| anyhow!("unknown task `{item_id}`"))?;
        let client = &self.client;
        let token = client.accounts.access_token(&client.account).await?;
        if client
            .task(&token, list, task)
            .await?
            .assignment_info
            .is_some()
        {
            return Ok(false);
        }
        let due = date.map(due_field);
        client
            .patch(&token, list, task, serde_json::json!({ "due": due }))
            .await?;
        Ok(true)
    }

    /// Creates a task in the source's list, or the default list when showing
    /// every list. Deadlines can only be set once the task exists.
    async fn create_task(
        &self,
        title: &str,
        notes: Option<&str>,
        deadline: Option<NaiveDate>,
        scheduled: Option<NaiveDate>,
    ) -> anyhow::Result<()> {
        let client = &self.client;
        let token = client.accounts.access_token(&client.account).await?;
        let list = if self.list == ALL_LISTS {
            DEFAULT_LIST
        } else {
            &self.list
        };
        let task = client.insert(&token, list, title, notes, scheduled).await?;
        if deadline.is_some() {
            client.set_deadline(&token, &task, deadline).await?;
        }
        Ok(())
    }

    async fn run_action(&self, item_id: &str, action: &str) -> anyhow::Result<()> {
        match action {
            COMPLETE => {
                self.patch(item_id, serde_json::json!({ "status": "completed" }))
                    .await
            }
            DELETE => {
                let (list, task) = item_id
                    .split_once('/')
                    .ok_or_else(|| anyhow!("unknown task `{item_id}`"))?;
                let client = &self.client;
                let token = client.accounts.access_token(&client.account).await?;
                client.delete(&token, list, task).await
            }
            _ => Err(anyhow!("unknown action `{action}`")),
        }
    }
}

#[async_trait]
impl Source for GoogleTasksSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    fn google_account(&self) -> Option<&str> {
        Some(&self.client.account)
    }

    async fn fetch(&self) -> Result<Vec<SourceItem>, SourceError> {
        self.items()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn perform(&self, item_id: &str, action: &str) -> Result<(), SourceError> {
        self.run_action(item_id, action)
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn set_due(&self, item_id: &str, due: Option<DateTime<Utc>>) -> Result<(), SourceError> {
        self.set_date(item_id, due.map(|due| due.date_naive()))
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn set_scheduled(
        &self,
        item_id: &str,
        scheduled: Option<DateTime<Utc>>,
    ) -> Result<bool, SourceError> {
        self.schedule(item_id, scheduled.map(|date| date.date_naive()))
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn rename(
        &self,
        item_id: &str,
        title: &str,
        description: Option<&str>,
    ) -> Result<(), SourceError> {
        let mut patch = serde_json::json!({ "title": title });
        if let Some(notes) = description {
            patch["notes"] = notes.into();
        }
        self.patch(item_id, patch)
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn create(
        &self,
        title: &str,
        description: Option<&str>,
        due: Option<DateTime<Utc>>,
        scheduled: Option<DateTime<Utc>>,
    ) -> Result<(), SourceError> {
        let date = |date: DateTime<Utc>| date.date_naive();
        self.create_task(title, description, due.map(date), scheduled.map(date))
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(json: Value) -> Task {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn default_due_dates_count_from_modified_only() {
        // Google doesn't say when tasks were created.
        assert_eq!(
            source_type().due_from_choices(),
            [(crate::due::DueFrom::Modified, "Counted from last change")]
        );
    }

    #[test]
    fn maps_tasks() {
        let item = task(serde_json::json!({
            "id": "t1",
            "title": "Buy milk",
            "notes": "Semi-skimmed",
            "status": "needsAction",
            // Due on the deadline, scheduled for the due date.
            "due": "2026-11-25T00:00:00.000Z",
            "deadline": { "date": { "year": 2026, "month": 12, "day": 1 } },
            "updated": "2026-11-20T10:00:00.000Z",
            "webViewLink": "https://tasks.google.com/task/t1",
        }))
        .into_item("me@example.com", "inbox", None);
        assert_eq!(item.id, "inbox/t1");
        assert_eq!(item.kind, ItemKind::Task);
        assert_eq!(item.actions.len(), 2);
        assert_eq!(item.actions[0].id, "complete");
        assert_eq!(item.actions[1].id, "delete");
        assert_eq!(item.title.summarized, "Buy milk");
        assert_eq!(item.url, "https://tasks.google.com/task/t1");
        assert_eq!(
            item.link.as_deref(),
            Some(
                "https://accounts.google.com/AccountChooser?Email=me%40example.com\
                 &continue=https%3A%2F%2Ftasks.google.com%2Ftask%2Ft1"
            )
        );
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("Semi-skimmed")
        );
        assert_eq!(
            item.context.as_deref(),
            Some("The user has a task \"Buy milk\": Semi-skimmed")
        );
        assert_eq!(item.modified.to_rfc3339(), "2026-11-20T10:00:00+00:00");
        assert_eq!(item.due.unwrap().to_rfc3339(), "2026-12-01T12:00:00+00:00");
        assert_eq!(
            item.scheduled.unwrap().to_rfc3339(),
            "2026-11-25T12:00:00+00:00"
        );
        assert_eq!(item.icon, None);
    }

    #[test]
    fn maps_assigned_tasks() {
        let item = task(serde_json::json!({
            "id": "t1",
            "title": "Review this",
            // Assigned tasks can't have deadlines, so they use their due date.
            "due": "2026-11-25T00:00:00.000Z",
            "updated": "2026-11-20T10:00:00.000Z",
            "webViewLink": "https://tasks.google.com/task/t1",
            "assignmentInfo": {
                "linkToTask": "https://docs.google.com/document/d/1DocIdAbCdEfGhIjKlMnOpQr/edit?disco=c1",
                "surfaceType": "DOCUMENT",
            },
        }))
        .into_item("me@example.com", "inbox", None);
        // The task's own link still identifies it.
        assert_eq!(item.url, "https://tasks.google.com/task/t1");
        assert_eq!(
            item.link.as_deref(),
            Some(
                "https://accounts.google.com/AccountChooser?Email=me%40example.com\
                 &continue=https%3A%2F%2Fdocs.google.com%2Fdocument%2Fd%2F1DocIdAbCdEfGhIjKlMnOpQr%2Fedit%3Fdisco%3Dc1"
            )
        );
        assert_eq!(item.due.unwrap().to_rfc3339(), "2026-11-25T12:00:00+00:00");
        // Which isn't the day it's scheduled for.
        assert_eq!(item.scheduled, None);
        assert_eq!(
            item.context.as_deref(),
            Some("The user was assigned a task \"Review this\" in a document or chat space")
        );
        // It's about the Doc it was assigned in.
        assert_eq!(
            item.references,
            [
                references::google_task("t1"),
                references::google_drive("1DocIdAbCdEfGhIjKlMnOpQr")
            ]
        );
    }

    #[test]
    fn prefixes_the_list_when_showing_all_lists() {
        let json = serde_json::json!({
            "id": "t1",
            "title": "",
            "due": "2026-11-25T00:00:00.000Z",
            "updated": "2026-11-20T10:00:00Z",
        });
        let item = task(json.clone()).into_item("me@example.com", "shop", Some("Groceries"));
        assert_eq!(item.title.summarized, "(No title)");
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("Groceries")
        );
        assert_eq!(item.url, "https://tasks.google.com/#t1");
        assert_eq!(item.due, None);
        assert_eq!(
            item.scheduled.unwrap().to_rfc3339(),
            "2026-11-25T12:00:00+00:00"
        );

        let mut with_notes = json;
        with_notes["notes"] = "Some notes".into();
        let item = task(with_notes).into_item("me@example.com", "shop", Some("Groceries"));
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("Groceries · Some notes")
        );
        assert_eq!(
            item.context.as_deref(),
            Some("The user has a task \"(No title)\" in their list \"Groceries\": Some notes")
        );
    }

    #[test]
    fn references_linked_bugs_and_patches() {
        let item = task(serde_json::json!({
            "id": "t1",
            "title": "Review https://phabricator.services.mozilla.com/D9",
            "notes": "For https://bugzilla.mozilla.org/show_bug.cgi?id=42",
            "updated": "2026-11-20T10:00:00Z",
        }))
        .into_item("me@example.com", "inbox", None);
        assert_eq!(
            item.references,
            [
                references::google_task("t1"),
                references::phab(9),
                references::bugzilla(42)
            ]
        );
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("For https://bugzilla.mozilla.org/show_bug.cgi?id=42")
        );
    }

    #[test]
    fn leaves_out_notes_that_are_only_links() {
        let notes = "https://bugzilla.mozilla.org/show_bug.cgi?id=42\nhttps://example.com/a";
        let only_links = |list| {
            task(serde_json::json!({
                "id": "t1",
                "title": "Look at these",
                "notes": notes,
                "updated": "2026-11-20T10:00:00Z",
            }))
            .into_item("me@example.com", "inbox", list)
        };
        let item = only_links(None);
        assert_eq!(item.description, None);
        // But they're edited as they are.
        assert_eq!(item.editable_description.as_deref(), Some(notes));
        // They're still references.
        assert_eq!(
            item.references,
            [
                references::google_task("t1"),
                references::bugzilla(42),
                references::web("https://example.com/a").unwrap()
            ]
        );
        assert_eq!(
            only_links(Some("Work"))
                .description
                .as_ref()
                .map(|d| d.summarized.as_str()),
            Some("Work")
        );
        // Without the list's name.
        assert_eq!(
            only_links(Some("Work")).editable_description.as_deref(),
            Some(notes)
        );
    }

    #[test]
    fn decodes_web_ids() {
        // The task's webViewLink is https://tasks.google.com/task/U5wj3rlCIB3sRxxS.
        assert_eq!(
            web_id("VTV3ajNybENJQjNzUnh4Uw").unwrap(),
            "U5wj3rlCIB3sRxxS"
        );
        assert_eq!(
            web_id("WmQ5UjRFU3QzN1NJRi02cA").unwrap(),
            "Zd9R4ESt37SIF-6p"
        );
        assert!(web_id("not base64!").is_err());
    }

    #[test]
    fn encodes_list_ids() {
        assert_eq!(urlencode("abc"), "abc");
        assert_eq!(urlencode("a/b c"), "a%2Fb%20c");
    }
}
