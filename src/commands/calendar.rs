//! Bereich `calendar` der Befehls-Schicht (#527, 3.12.0): Kalender und Reiter „Zeit“ – was die Oberfläche kann und die
//! Werkzeuge (`list_calendar_events` …, `list_alarms` …, `list_clocks`) nicht: Optionen und Ansicht des Kalenders lesen,
//! Ansicht wechseln, Quellen des Kalenders schalten, Weltuhren anlegen/ändern, Timer-Vorlagen anlegen und Timer bzw.
//! Stoppuhren mit einem Ticket verknüpfen (Zeiterfassung).
//!
//! * Stufen: Lesen und Ansicht (Steuern) wie bisher; Verknüpfen mit einem Ticket Steuern (im Ticket-Projekt und in
//!   „Allgemein“); Struktur (Quellen, Weltuhren, Vorlagen) Verwalten – in „Allgemein“ bzw. im Projekt der Quellen.
//! * **Nie:** löschen (Termine, Weltuhren, Vorlagen, Timer, Stoppuhren, Geburtstage), Erinnerungen ein-/ausschalten
//!   (Benachrichtigungen bleiben Sache des Nutzers), Geburtstage anlegen oder ändern (Daten anderer Menschen, seit 3.2.0 nur
//!   lesbar), Klingeln beenden oder schlummern, Zeit buchen (das fragt Paneldeck den Nutzer).
//!
//! Ausgeführt in `calendar::cmds` (Test `every_calendar_command_is_dispatched`), eingebunden in `App::mcp_calendar_cmd`.

use super::{opt, opt_null, req, Command, Kind};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "calendar";

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    // ---- Kalender
    Command {
        id: "calendar.options.get",
        area: AREA,
        level: McpLevel::Read,
        expert_only: false,
        summary: "Read the calendar options: the current view (month, week, day, list) and day shown, whether event reminders are on (only the user switches them), and the sources shown besides own events (due dates, sprints, versions, booked time) as default and per project you can see.",
        params: &[],
    },
    Command {
        id: "calendar.view.show",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Switch the calendar of the Time tab to a view (month, week, day, list) and/or a day. Changes only what the user sees, no data.",
        params: &[opt("view", Kind::Str, "month, week, day or list"), opt("date", Kind::Str, "Day YYYY-MM-DD to show (default: keep)")],
    },
    Command {
        id: "calendar.sources.set",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Choose what the calendar shows besides own events (due dates, sprints, versions, booked time): the default for all projects (needs Manage in General) or the switches of one ticket project (needs Manage there). use_default drops a project's own switches. Returns `undo`.",
        params: &[
            opt("project", Kind::Str, "Ticket project key (e.g. PAN); omitted = the default for all projects"),
            opt("due", Kind::Bool, "Due dates of tickets and to-do cards"),
            opt("sprints", Kind::Bool, "Sprints"),
            opt("versions", Kind::Bool, "Versions and milestones"),
            opt("time", Kind::Bool, "Booked time"),
            opt("use_default", Kind::Bool, "true = the project follows the default again (only with project)"),
        ],
    },
    // ---- Reiter „Zeit“: Weltuhren
    Command {
        id: "calendar.clock.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Add a world clock to the Time tab (needs Manage in General): zone as IANA name (e.g. Asia/Tokyo), optional label and analog face. Returns the clock like list_clocks.",
        params: &[req("zone", Kind::Str, "IANA time zone, e.g. Europe/Berlin"), opt("label", Kind::Str, "Label (at most 100 characters; default: the city)"), opt("analog", Kind::Bool, "Analog face (default false)")],
    },
    Command {
        id: "calendar.clock.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Change a world clock of the Time tab (needs Manage in General): label, zone, analog face. Returns the clock and `undo`.",
        params: &[
            req("clock", Kind::Int, "Clock id from list_clocks"),
            opt("label", Kind::Str, "New label (empty = the city)"),
            opt("zone", Kind::Str, "New IANA time zone"),
            opt("analog", Kind::Bool, "Analog face"),
        ],
    },
    // ---- Timer-Vorlagen und Zeiterfassung
    Command {
        id: "calendar.timer_preset.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Save a timer preset in the Time tab (needs Manage in General; like \"Save as preset\"): name and duration. create_timer can then start timers from it.",
        params: &[req("duration", Kind::Any, "Seconds (integer) or text such as \"4m\", \"1h 30m\", \"1:30\" (max 100 h)"), opt("name", Kind::Str, "Name (at most 100 characters)")],
    },
    Command {
        id: "calendar.timer.link_ticket",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Link a timer with a ticket for time tracking (only while the user has switched on booking time in the Time tab options): when it ends, Paneldeck asks the user whether to book the time. ticket null removes the link. Returns the timer and `undo`.",
        params: &[req("timer", Kind::Int, "Timer id from list_timers"), opt_null("ticket", Kind::Str, "Ticket key such as PAN-12; null removes the link")],
    },
    Command {
        id: "calendar.stopwatch.link_ticket",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Link a stopwatch with a ticket for time tracking (only while the user has switched on booking time in the Time tab options): when it stops, Paneldeck asks the user whether to book the time. ticket null removes the link. Returns the stopwatch and `undo`.",
        params: &[req("stopwatch", Kind::Int, "Stopwatch id from list_stopwatches"), opt_null("ticket", Kind::Str, "Ticket key such as PAN-12; null removes the link")],
    },
];
