//! Default due dates, counted from the date of one of the times an item
//! has.

use chrono::{DateTime, Datelike, Days, NaiveDate, Utc, Weekday};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::sources::SourceItem;

/// Which of an item's times a default due date counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DueFrom {
    /// The source specific time, the item's `due_from` (e.g. when a review
    /// was requested).
    Requested,
    Created,
    Modified,
}

impl DueFrom {
    pub fn as_str(self) -> &'static str {
        match self {
            DueFrom::Requested => "requested",
            DueFrom::Created => "created",
            DueFrom::Modified => "modified",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "requested" => Some(DueFrom::Requested),
            "created" => Some(DueFrom::Created),
            "modified" => Some(DueFrom::Modified),
            _ => None,
        }
    }

    /// The item's time of this kind, if it has one.
    pub fn time(self, item: &SourceItem) -> Option<DateTime<Utc>> {
        match self {
            DueFrom::Requested => item.due_from,
            DueFrom::Created => item.created,
            DueFrom::Modified => Some(item.modified),
        }
    }
}

/// Whether items need their requested time (`due_from`) for `default_due`.
pub fn counts_from_requested(default_due: Option<DefaultDue>) -> bool {
    default_due.is_some_and(|d| d.from == DueFrom::Requested)
}

/// A source's default due date: `days` after each item's `from` time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultDue {
    pub days: u32,
    /// Count only Monday to Friday.
    pub business_days: bool,
    pub from: DueFrom,
}

impl DefaultDue {
    /// The due date for `item`, if it has the time this counts from: `days`
    /// after the date of that time in `timezone`.
    pub fn due(&self, item: &SourceItem, timezone: Tz) -> Option<NaiveDate> {
        self.from.time(item).map(|time| {
            let date = time.with_timezone(&timezone).date_naive();
            add_days(date, self.days, self.business_days)
        })
    }
}

fn is_weekend(date: NaiveDate) -> bool {
    matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

/// `days` days after `from`. Business days step forward a day at a time,
/// counting only weekdays (with no holidays).
pub fn add_days(from: NaiveDate, days: u32, business_days: bool) -> NaiveDate {
    if !business_days {
        return from + Days::new(u64::from(days));
    }
    let mut due = from;
    let mut left = days;
    while left > 0 {
        due = due + Days::new(1);
        if !is_weekend(due) {
            left -= 1;
        }
    }
    due
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::sources::ItemKind;

    /// A date in November 2026, when the 23rd is a Monday.
    fn day(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    fn december(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn adds_calendar_days() {
        assert_eq!(day(23).weekday(), Weekday::Mon);
        assert_eq!(add_days(day(27), 3, false), day(30));
        assert_eq!(add_days(day(27), 0, false), day(27));
    }

    #[test]
    fn adds_business_days() {
        // Wednesday + 1 is Thursday.
        assert_eq!(add_days(day(25), 1, true), day(26));
        // Friday + 1 is Monday.
        assert_eq!(add_days(day(27), 1, true), day(30));
        // Thursday + 3 skips the weekend.
        assert_eq!(add_days(day(26), 3, true), december(1));
        // Wednesday + 5 is the next Wednesday.
        assert_eq!(add_days(day(25), 5, true), december(2));
    }

    #[test]
    fn starts_counting_after_weekends() {
        // Saturday or Sunday + 1 is Monday.
        assert_eq!(add_days(day(28), 1, true), day(30));
        assert_eq!(add_days(day(29), 1, true), day(30));
        // Saturday + 2 is Tuesday.
        assert_eq!(add_days(day(28), 2, true), december(1));
    }

    fn modified_at(time: DateTime<Utc>) -> SourceItem {
        SourceItem {
            id: "a".into(),
            kind: ItemKind::Task,
            title: "A".into(),
            url: "https://example.com/a".into(),
            link: None,
            icon: None,
            modified: time,
            created: None,
            description: None,
            due: None,
            scheduled: None,
            actions: Vec::new(),
            due_from: None,
            author_active: None,
            references: Vec::new(),
            context: None,
            editable_description: None,
            links_text: None,
        }
    }

    #[test]
    fn counts_from_the_date_in_the_time_zone() {
        let default_due = DefaultDue {
            days: 1,
            business_days: false,
            from: DueFrom::Modified,
        };
        // Late on the 25th and early on the 26th in UTC.
        let late = modified_at(Utc.with_ymd_and_hms(2026, 11, 25, 23, 30, 0).unwrap());
        let early = modified_at(Utc.with_ymd_and_hms(2026, 11, 26, 0, 30, 0).unwrap());
        assert_eq!(default_due.due(&late, Tz::UTC), Some(day(26)));
        assert_eq!(default_due.due(&early, Tz::UTC), Some(day(27)));
        // Both are on the 25th in Los Angeles.
        let zone = Tz::America__Los_Angeles;
        assert_eq!(default_due.due(&late, zone), Some(day(26)));
        assert_eq!(default_due.due(&early, zone), Some(day(26)));
        // And on the 26th in Tokyo.
        let zone = Tz::Asia__Tokyo;
        assert_eq!(default_due.due(&late, zone), Some(day(27)));
        assert_eq!(default_due.due(&early, zone), Some(day(27)));
    }
}
