//! Lists the events of one of a Google account's calendars for the agenda,
//! from a day ago to three days ahead, so every time zone's today and
//! tomorrow are covered.
//!
//! Each event refers to its attachments and to the links in its description
//! and location, but not to its own page or its video call. Attached Drive
//! files' titles and icons name them when the Drive lookup can't.
//!
//! The user's answer to an event's invitation can be changed, as the
//! attendee the event marks as them, which isn't always the account's
//! address (e.g. in a calendar shared with them).
//!
//! A recurring event's occurrences carry its id (`recurringEventId`) as
//! their series, and a series has ended once it has no occurrence from now
//! on.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, anyhow};
use async_trait::async_trait;
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, SecondsFormat, Utc};
use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{
    EventAttachment, EventResponse, EventTime, Field, FieldKind, FieldOption, Source,
    SourceContext, SourceEntry, SourceError, SourceEvent, SourceType, references,
};
use crate::accounts::{self, Accounts, GOOGLE};
use crate::google;

const ICON: &str = "https://www.gstatic.com/images/branding/product/1x/calendar_2020q4_48dp.png";
/// Listing calendars (`calendarList`), and the colour palette (`colors`).
const CALENDAR_LIST_SCOPE: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
/// Listing events, and answering their invitations.
const EVENTS_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";
/// Event types that aren't shown: they're more status than event.
const HIDDEN_TYPES: &[&str] = &["workingLocation", "outOfOffice", "focusTime"];
/// Links that join video calls, for events whose call is only linked to in
/// their description or location: a host (also matching its subdomains)
/// and the path prefixes of its call links.
const VIDEO_CALLS: &[(&str, &[&str])] = &[
    ("zoom.us", &["/j/", "/my/", "/w/"]),
    ("meet.google.com", &["/"]),
    ("teams.microsoft.com", &["/l/meetup-join/", "/meet/"]),
    ("teams.live.com", &["/meet/"]),
    ("webex.com", &["/meet/", "/join/", "/wbxmjs/joinservice/"]),
];

#[derive(Debug, Clone, Deserialize)]
struct GoogleCalendarConfig {
    account: String,
    calendar: String,
    #[serde(default)]
    all_day: bool,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "google-calendar",
        "Google Calendar",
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
                key: "calendar",
                label: "Calendar",
                kind: FieldKind::Select,
                required: true,
                placeholder: None,
                help: None,
                provider: None,
                shown_when: None,
            },
            Field {
                key: "all_day",
                label: "Show all-day events",
                kind: FieldKind::Checkbox,
                required: false,
                placeholder: None,
                help: None,
                provider: None,
                shown_when: None,
            },
        ],
        |config, context| {
            let config: GoogleCalendarConfig = serde_json::from_value(config.clone())?;
            Ok(Arc::new(GoogleCalendarSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_scope(GOOGLE, CALENDAR_LIST_SCOPE)
    .with_scope(GOOGLE, EVENTS_SCOPE)
    .events_only()
    .with_options(|_, config, context| {
        Box::pin(async move {
            let Some(account) = config.get("account").and_then(Value::as_str) else {
                return Ok(Vec::new());
            };
            let client = CalendarClient::new(&context, account.to_string())?;
            let calendars: Vec<CalendarListEntry> =
                client.get_all("/users/me/calendarList", &[]).await?;
            Ok(calendars
                .into_iter()
                .map(|calendar| FieldOption {
                    label: calendar.name(),
                    value: calendar.id,
                })
                .collect())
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
struct CalendarListEntry {
    id: String,
    #[serde(default)]
    summary: String,
    /// The name the user gave the calendar.
    #[serde(rename = "summaryOverride", default)]
    summary_override: Option<String>,
    #[serde(rename = "backgroundColor", default)]
    background_color: Option<String>,
}

impl CalendarListEntry {
    fn name(&self) -> String {
        self.summary_override
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.summary.clone())
    }
}

#[derive(Deserialize)]
struct Colors {
    #[serde(default)]
    event: HashMap<String, Color>,
}

#[derive(Deserialize)]
struct Color {
    background: String,
}

#[derive(Deserialize)]
struct Event {
    id: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(rename = "htmlLink", default)]
    html_link: Option<String>,
    #[serde(rename = "colorId", default)]
    color_id: Option<String>,
    #[serde(rename = "iCalUID", default)]
    ical_uid: Option<String>,
    /// Set for occurrences of recurring events.
    #[serde(rename = "recurringEventId", default)]
    recurring_event_id: Option<String>,
    #[serde(rename = "eventType", default)]
    event_type: Option<String>,
    // Cancelled occurrences may have no times.
    #[serde(default)]
    start: Option<EventDate>,
    #[serde(default)]
    end: Option<EventDate>,
    #[serde(default)]
    attendees: Vec<Attendee>,
    /// The event's Meet call.
    #[serde(rename = "hangoutLink", default)]
    hangout_link: Option<String>,
    /// The event's conference, Meet's or an add-on's (e.g. Zoom's).
    #[serde(rename = "conferenceData", default)]
    conference_data: Option<ConferenceData>,
    /// HTML.
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

/// A file attached to an event, usually from Drive.
#[derive(Deserialize)]
struct Attachment {
    #[serde(rename = "fileId", default)]
    file_id: Option<String>,
    #[serde(rename = "fileUrl", default)]
    file_url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(rename = "iconLink", default)]
    icon_link: Option<String>,
}

#[derive(Deserialize)]
struct ConferenceData {
    #[serde(rename = "entryPoints", default)]
    entry_points: Vec<EntryPoint>,
}

/// A way into a conference: `video`, `phone`, `sip` or `more`.
#[derive(Deserialize)]
struct EntryPoint {
    #[serde(rename = "entryPointType", default)]
    kind: Option<String>,
    #[serde(default)]
    uri: Option<String>,
}

#[derive(Deserialize)]
struct EventDate {
    /// Set for all-day events.
    #[serde(default)]
    date: Option<NaiveDate>,
    #[serde(rename = "dateTime", default)]
    date_time: Option<DateTime<FixedOffset>>,
}

#[derive(Deserialize)]
struct Attendee {
    /// Whether this attendee is the calendar's owner.
    #[serde(rename = "self", default)]
    is_self: bool,
    #[serde(default)]
    email: Option<String>,
    #[serde(rename = "responseStatus", default)]
    response_status: Option<String>,
}

impl Event {
    /// The email address of the attendee who's the user, if they're one.
    fn self_email(&self) -> Option<String> {
        self.attendees
            .iter()
            .find(|attendee| attendee.is_self)
            .and_then(|attendee| attendee.email.clone())
    }

    /// The event to show, if it should be: `palette` maps colour ids to
    /// colours, and `calendar_color` is for events without one.
    fn into_event(
        self,
        email: &str,
        palette: &HashMap<String, String>,
        calendar_color: Option<&str>,
        all_day: bool,
    ) -> Option<SourceEvent> {
        if self.status.as_deref() == Some("cancelled") {
            return None;
        }
        if HIDDEN_TYPES.contains(&self.event_type.as_deref().unwrap_or_default()) {
            return None;
        }
        let (start, end) = (self.start?, self.end?);
        let time = match (start.date_time, end.date_time, start.date, end.date) {
            (Some(start), Some(end), _, _) => EventTime::Timed {
                start: start.to_utc(),
                end: end.to_utc(),
            },
            (_, _, Some(start), Some(end)) if all_day => EventTime::AllDay { start, end },
            _ => return None,
        };
        let response = match self.attendees.iter().find(|a| a.is_self) {
            None => EventResponse::None,
            Some(attendee) => match attendee.response_status.as_deref() {
                Some("accepted") => EventResponse::Accepted,
                Some("tentative") => EventResponse::Tentative,
                Some("declined") => EventResponse::Declined,
                _ => EventResponse::Unanswered,
            },
        };
        let color = self
            .color_id
            .and_then(|id| palette.get(&id).cloned())
            .or_else(|| calendar_color.map(str::to_string));
        let title = self
            .summary
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "(No title)".to_string());
        let conference_url = self
            .conference_data
            .into_iter()
            .flat_map(|data| data.entry_points)
            .find(|entry| entry.kind.as_deref() == Some("video"))
            .and_then(|entry| entry.uri)
            .or(self.hangout_link.clone());

        // Attached Drive files are referred to by id alone, so they're named
        // by looking them up, as the same files linked elsewhere are, or
        // else by the attachment's title.
        let mut found = Vec::new();
        let mut attachments = BTreeMap::new();
        for attachment in self.attachments {
            match (attachment.file_id, attachment.file_url) {
                (Some(id), _) => {
                    found.push(references::google_drive(&id));
                    if let Some(name) = attachment.title.filter(|t| !t.trim().is_empty()) {
                        let icon = attachment.icon_link;
                        attachments.insert(id, EventAttachment { name, icon });
                    }
                }
                (None, Some(url)) => found.extend(references::in_text(&url)),
                (None, None) => {}
            }
        }
        let links_text = match (&self.description, &self.location) {
            (Some(description), Some(location)) => Some(format!("{description}\n{location}")),
            (description, location) => description.clone().or(location.clone()),
        };
        for text in [&self.description, &self.location].into_iter().flatten() {
            found.extend(references::in_text(text));
        }
        // Without a conference, the first link to a video call is its call.
        let conference_url = conference_url.or_else(|| {
            found
                .iter()
                .filter(|reference| reference.source == "web")
                .find(|reference| is_video_call(&reference.id))
                .map(|reference| reference.id.clone())
        });
        // Not the event's own page or its video call, which the agenda links
        // to already. Compared as `web` references have them, normalised.
        let own: Vec<String> = [&conference_url, &self.hangout_link, &self.html_link]
            .into_iter()
            .flatten()
            .filter_map(|link| references::web(link)?.url())
            .collect();
        let mut event_references = Vec::new();
        for reference in found {
            if !reference.url().is_some_and(|url| own.contains(&url)) {
                references::push(&mut event_references, reference);
            }
        }

        let url = self
            .html_link
            .unwrap_or_else(|| "https://calendar.google.com/calendar/".to_string());
        Some(SourceEvent {
            id: self.id,
            title,
            link: Some(google::account_chooser(email, &url)),
            url,
            color,
            ical_uid: self.ical_uid,
            conference_url,
            response,
            recurring: self.recurring_event_id.is_some(),
            series_id: self.recurring_event_id,
            references: event_references,
            links_text,
            attachments,
            time,
        })
    }
}

/// Whether a `web` reference's URL joins a video call (`VIDEO_CALLS`).
fn is_video_call(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let host_len = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(host_len);
    VIDEO_CALLS.iter().any(|(call_host, paths)| {
        references::is_shortened(host, &[call_host])
            && paths
                .iter()
                .any(|prefix| path.starts_with(prefix) && path.len() > prefix.len())
    })
}

/// Calls the Calendar API as an account.
struct CalendarClient {
    accounts: Arc<Accounts>,
    account: String,
    http: reqwest::Client,
    api_url: String,
}

impl CalendarClient {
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
                .calendar_api_url
                .trim_end_matches('/')
                .to_string(),
        })
    }

    /// Gets `path`, failing if it's not found as the calendar must be what's
    /// missing.
    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<T> {
        self.get_if_found(path, query).await?.ok_or_else(|| {
            anyhow!(
                "Google Calendar can't find the calendar; choose another in the source's settings"
            )
        })
    }

    /// Gets `path`, or `None` if it's not found.
    async fn get_if_found<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<Option<T>> {
        let response = self
            .accounts
            .send_google(&self.account, || {
                self.http
                    .get(format!("{}{path}", self.api_url))
                    .query(query)
            })
            .await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Calendar returned {status}: {message}"));
        }
        response
            .json()
            .await
            .map(Some)
            .context("unexpected response from Google Calendar")
    }

    async fn patch(&self, path: &str, query: &[(&str, &str)], body: &Value) -> anyhow::Result<()> {
        let response = self
            .accounts
            .send_google(&self.account, || {
                self.http
                    .patch(format!("{}{path}", self.api_url))
                    .query(query)
                    .json(body)
            })
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Calendar returned {status}: {message}"));
        }
        Ok(())
    }

    /// Fetches every page of a list endpoint.
    async fn get_all<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<Vec<T>> {
        let mut items = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut query = query.to_vec();
            if let Some(page_token) = &page_token {
                query.push(("pageToken", page_token));
            }
            let page: Page<T> = self.get(path, &query).await?;
            items.extend(page.items);
            match page.next_page_token {
                Some(next) => page_token = Some(next),
                None => return Ok(items),
            }
        }
    }
}

fn urlencode(segment: &str) -> String {
    let mut url = reqwest::Url::parse("http://x/").unwrap();
    url.path_segments_mut().unwrap().push(segment);
    url.path()[1..].to_string()
}

fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

struct GoogleCalendarSource {
    client: CalendarClient,
    calendar: String,
    all_day: bool,
    /// Event colours by id, fetched once as they never change.
    palette: Mutex<Option<HashMap<String, String>>>,
    /// The email address of the attendee who's the user, by event id, from
    /// the last fetch, to answer invitations as.
    self_emails: Mutex<HashMap<String, String>>,
}

impl GoogleCalendarSource {
    fn new(context: &SourceContext, config: GoogleCalendarConfig) -> anyhow::Result<Self> {
        Ok(Self {
            client: CalendarClient::new(context, config.account)?,
            calendar: config.calendar,
            all_day: config.all_day,
            palette: Mutex::new(None),
            self_emails: Mutex::new(HashMap::new()),
        })
    }

    async fn palette(&self) -> anyhow::Result<HashMap<String, String>> {
        if let Some(palette) = self.palette.lock().unwrap().clone() {
            return Ok(palette);
        }
        let colors: Colors = self.client.get("/colors", &[]).await?;
        let palette: HashMap<String, String> = colors
            .event
            .into_iter()
            .map(|(id, color)| (id, color.background))
            .collect();
        *self.palette.lock().unwrap() = Some(palette.clone());
        Ok(palette)
    }

    async fn events(&self) -> anyhow::Result<Vec<SourceEvent>> {
        let client = &self.client;
        let account = accounts::get_account(client.accounts.pool(), &client.account)
            .await?
            .ok_or_else(|| anyhow!("unknown account `{}`", client.account))?;
        let calendar = urlencode(&self.calendar);
        let entry: CalendarListEntry = client
            .get(&format!("/users/me/calendarList/{calendar}"), &[])
            .await?;
        let palette = self.palette().await?;
        let now = Utc::now();
        let (from, to) = (
            rfc3339(now - Duration::days(1)),
            rfc3339(now + Duration::days(3)),
        );
        let events: Vec<Event> = client
            .get_all(
                &format!("/calendars/{calendar}/events"),
                &[
                    ("singleEvents", "true"),
                    ("orderBy", "startTime"),
                    ("timeMin", &from),
                    ("timeMax", &to),
                ],
            )
            .await?;
        *self.self_emails.lock().unwrap() = events
            .iter()
            .filter_map(|event| Some((event.id.clone(), event.self_email()?)))
            .collect();
        Ok(events
            .into_iter()
            .filter_map(|event| {
                event.into_event(
                    &account.name,
                    &palette,
                    entry.background_color.as_deref(),
                    self.all_day,
                )
            })
            .collect())
    }
}

#[async_trait]
impl Source for GoogleCalendarSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    fn google_account(&self) -> Option<&str> {
        Some(&self.client.account)
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let events = self
            .events()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(events.into_iter().map(SourceEntry::Event).collect())
    }

    /// Changes only the user's own answer: with `attendeesOmitted` the other
    /// attendees are left as they are.
    async fn respond(
        &self,
        event_id: &str,
        response: EventResponse,
        note: Option<&str>,
    ) -> Result<(), SourceError> {
        let Some(email) = self.self_emails.lock().unwrap().get(event_id).cloned() else {
            return Err(SourceError::Message(
                "you aren't invited to this event".to_string(),
            ));
        };
        let mut attendee = json!({ "email": email, "responseStatus": response.as_str() });
        if let (EventResponse::Declined, Some(note)) = (response, note) {
            attendee["comment"] = json!(note);
        }
        let body = json!({ "attendeesOmitted": true, "attendees": [attendee] });
        let client = &self.client;
        let path = format!(
            "/calendars/{}/events/{}",
            urlencode(&self.calendar),
            urlencode(event_id)
        );
        client
            .patch(&path, &[("sendUpdates", "all")], &body)
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    /// Ended when it has no occurrence from now on, or is gone (deleted:
    /// a missing calendar fails the fetch before this is asked).
    async fn series_ended(&self, series_id: &str) -> Result<bool, SourceError> {
        let path = format!(
            "/calendars/{}/events/{}/instances",
            urlencode(&self.calendar),
            urlencode(series_id)
        );
        let now = rfc3339(Utc::now());
        let page: Option<Page<Value>> = self
            .client
            .get_if_found(&path, &[("timeMin", &now), ("maxResults", "1")])
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(page.is_none_or(|page| page.items.is_empty()))
    }
}
