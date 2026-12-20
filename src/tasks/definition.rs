//! Windows Task Scheduler XML, restricted to one interactive principal, one
//! calendar trigger and one fixed action. No command interpreter is involved.
use super::{Checked, Enrollment};
use roxmltree::{Document, Node};
const NS: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";

pub(super) fn encode(xml: &str) -> Vec<u8> {
    std::iter::once(0xfeffu16)
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

pub(super) fn decode(bytes: &[u8]) -> Checked<String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[b'<', 0]) {
        let (pairs, tail) = bytes.as_chunks::<2>();
        if !tail.is_empty() {
            return Err("Truncated task XML".into());
        }
        let text = String::from_utf16(
            &pairs
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .map_err(|_| "Invalid UTF-16 task XML")?;
        return Ok(text.trim_start_matches('\u{feff}').into());
    }
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| "Unsupported Task Scheduler output encoding")?
        .trim_start_matches('\u{feff}')
        .to_owned())
}
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Copy, Clone)]
pub(super) struct LocalDate {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub weekday: u16,
    pub hour: u16,
    pub minute: u16,
}

impl LocalDate {
    fn advance(&mut self) {
        let leap = self.year.is_multiple_of(4)
            && (!self.year.is_multiple_of(100) || self.year.is_multiple_of(400));
        let length = match self.month {
            2 => {
                if leap {
                    29
                } else {
                    28
                }
            }
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        self.weekday = (self.weekday + 1) % 7;
        self.day += 1;
        if self.day > length {
            self.day = 1;
            self.month += 1;
            if self.month > 12 {
                self.month = 1;
                self.year += 1;
            }
        }
    }

    /// Local wall-clock value. Task Scheduler handles DST and catch-up.
    pub fn next(mut self, frequency: &str, day: &str, time: &str) -> Checked<String> {
        let spec = calendar(frequency, day)?;
        let (h, m) = time.split_once(':').ok_or("Invalid time")?;
        let hour = h.parse::<u16>().map_err(|_| "Invalid hour")?;
        let minute = m.parse::<u16>().map_err(|_| "Invalid minute")?;
        if hour > 23 || minute > 59 || time != format!("{hour:02}:{minute:02}") {
            return Err("Invalid local task time".into());
        }
        if (hour, minute) <= (self.hour, self.minute) {
            self.advance();
        }
        // A day-31 schedule can skip a short month. Never clamp it.
        for _ in 0..63 {
            let matches = match spec {
                Calendar::Daily => true,
                Calendar::Weekly(weekday) => self.weekday as usize == weekday,
                Calendar::Monthly(date) => self.day == date,
            };
            if matches {
                return Ok(format!(
                    "{:04}-{:02}-{:02}T{time}:00",
                    self.year, self.month, self.day
                ));
            }
            self.advance();
        }
        Err("No next calendar occurrence".into())
    }
}

enum Calendar {
    Daily,
    Weekly(usize),
    Monthly(u16),
}
fn calendar(frequency: &str, day: &str) -> Checked<Calendar> {
    match frequency {
        "daily" => Ok(Calendar::Daily),
        "weekly" => DAYS
            .iter()
            .position(|d| d.eq_ignore_ascii_case(day))
            .map(Calendar::Weekly)
            .ok_or_else(|| "Invalid weekday".into()),
        "monthly" => day
            .parse::<u16>()
            .ok()
            .filter(|n| (1..=31).contains(n))
            .map(Calendar::Monthly)
            .ok_or_else(|| "Invalid monthly day".into()),
        _ => Err("Unsupported schedule frequency".into()),
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn arguments(e: &Enrollment) -> String {
    format!("schedule run --apply --json --enrollment {}", e.nonce)
}

pub(super) fn xml(e: &Enrollment) -> Checked<String> {
    super::identity(e)?;
    let pattern = match calendar(&e.frequency, &e.day)? {
        Calendar::Daily => "<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>".into(),
        Calendar::Weekly(i) => format!(
            "<ScheduleByWeek><WeeksInterval>1</WeeksInterval><DaysOfWeek><{}/></DaysOfWeek></ScheduleByWeek>",
            DAYS[i]
        ),
        Calendar::Monthly(day) => {
            let months = MONTHS.iter().map(|m| format!("<{m}/>")).collect::<String>();
            format!(
                "<ScheduleByMonth><DaysOfMonth><Day>{day}</Day></DaysOfMonth><Months>{months}</Months></ScheduleByMonth>"
            )
        }
    };
    let exe = escape(e.exe.to_str().ok_or("Invalid executable path")?);
    let directory = escape(
        e.exe
            .parent()
            .and_then(|p| p.to_str())
            .ok_or("Missing executable directory")?,
    );
    Ok(format!(
        r#"<Task version="1.2" xmlns="{NS}">
  <Triggers><CalendarTrigger>
    <StartBoundary>{}</StartBoundary><Enabled>true</Enabled>{pattern}
  </CalendarTrigger></Triggers>
  <Principals><Principal id="Author">
    <UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>{}</StartWhenAvailable>
    <Enabled>true</Enabled><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author"><Exec>
    <Command>{exe}</Command><Arguments>{}</Arguments><WorkingDirectory>{directory}</WorkingDirectory>
  </Exec></Actions>
</Task>"#,
        escape(&e.start),
        e.sid,
        e.run_if_missed,
        arguments(e)
    ))
}

fn child<'a, 'b>(n: Node<'a, 'b>, name: &str) -> Checked<Node<'a, 'b>> {
    let mut items = n.children().filter(|v| v.has_tag_name((NS, name)));
    let one = items.next().ok_or("Task field missing")?;
    if items.next().is_some() {
        return Err("Repeated task field".into());
    }
    Ok(one)
}
fn only<'a, 'b>(n: Node<'a, 'b>, name: &str) -> Checked<Node<'a, 'b>> {
    if n.children().filter(Node::is_element).count() != 1 {
        return Err("Unexpected additional task content".into());
    }
    child(n, name)
}
fn field(n: Node<'_, '_>, name: &str, value: &str, default: &str) -> Checked<()> {
    if !n.children().any(|v| v.has_tag_name((NS, name))) && default == value {
        return Ok(());
    }
    let item = child(n, name)?;
    if item.children().count() != 1 || item.text() != Some(value) {
        return Err(format!("Unexpected task field {name}"));
    }
    Ok(())
}

// Task Scheduler adds defaults and can reorder XML. Compare the actual fields,
// then separately report an explicitly disabled task for safe revocation.
pub(super) fn inspect(e: &Enrollment, text: &str) -> Checked<bool> {
    super::identity(e)?;
    let doc = Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 5000,
            entity_resolver: None,
        },
    )
    .map_err(|_| "Invalid Task Scheduler XML")?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "Task")) {
        return Err("Unexpected task root".into());
    }
    let principal = only(child(root, "Principals")?, "Principal")?;
    field(principal, "UserId", &e.sid, "")?;
    field(principal, "LogonType", "InteractiveToken", "")?;
    field(principal, "RunLevel", "HighestAvailable", "")?;
    let actions = child(root, "Actions")?;
    if actions.attribute("Context") != Some("Author")
        || principal.attribute("id") != Some("Author")
        || child(principal, "GroupId").is_ok()
    {
        return Err("Unexpected scheduled principal".into());
    }
    let exec = only(actions, "Exec")?;
    field(
        exec,
        "Command",
        e.exe.to_str().ok_or("Invalid task executable")?,
        "",
    )?;
    field(exec, "Arguments", &arguments(e), "")?;
    field(
        exec,
        "WorkingDirectory",
        e.exe
            .parent()
            .and_then(|p| p.to_str())
            .ok_or("Invalid task directory")?,
        "",
    )?;
    let trigger = only(child(root, "Triggers")?, "CalendarTrigger")?;
    field(trigger, "StartBoundary", &e.start, "")?;
    field(trigger, "Enabled", "true", "true")?;
    let choice = calendar(&e.frequency, &e.day)?;
    let kind = match choice {
        Calendar::Daily => "ScheduleByDay",
        Calendar::Weekly(_) => "ScheduleByWeek",
        Calendar::Monthly(_) => "ScheduleByMonth",
    };
    if trigger
        .children()
        .filter(Node::is_element)
        .any(|n| !["StartBoundary", "Enabled", kind].contains(&n.tag_name().name()))
    {
        return Err("Unexpected calendar trigger options".into());
    }
    let schedule = child(trigger, kind)?;
    match choice {
        Calendar::Daily => field(schedule, "DaysInterval", "1", "1")?,
        Calendar::Weekly(i) => {
            field(schedule, "WeeksInterval", "1", "1")?;
            only(child(schedule, "DaysOfWeek")?, DAYS[i])?;
        }
        Calendar::Monthly(day) => {
            only(child(schedule, "DaysOfMonth")?, "Day")?;
            field(child(schedule, "DaysOfMonth")?, "Day", &day.to_string(), "")?;
            let months = child(schedule, "Months")?;
            if months.children().filter(Node::is_element).count() != 12 {
                return Err("Unexpected monthly trigger".into());
            }
            for name in MONTHS {
                child(months, name)?;
            }
        }
    }
    let settings = child(root, "Settings")?;
    if settings
        .children()
        .any(|n| n.has_tag_name((NS, "RestartOnFailure")))
    {
        return Err("Unexpected automatic restart of the scheduled task".into());
    }
    field(
        settings,
        "MultipleInstancesPolicy",
        "IgnoreNew",
        "IgnoreNew",
    )?;
    field(settings, "DisallowStartIfOnBatteries", "false", "true")?;
    field(settings, "StopIfGoingOnBatteries", "false", "true")?;
    field(settings, "AllowHardTerminate", "false", "true")?;
    field(
        settings,
        "StartWhenAvailable",
        if e.run_if_missed { "true" } else { "false" },
        "false",
    )?;
    field(settings, "ExecutionTimeLimit", "PT0S", "PT72H")?;
    if settings.children().any(|n| n.has_tag_name((NS, "Enabled"))) {
        match child(settings, "Enabled")?.text() {
            Some("true") => {}
            Some("false") => return Ok(false),
            _ => return Err("Invalid task enabled state".into()),
        }
    }
    Ok(true)
}
