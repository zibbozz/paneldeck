//! Bereich `tickets` der Befehls-Schicht (#527, 3.12.0): Ticket-Schema im Expertenmodus – lesen (Stufe Lesen) und
//! Struktur ändern (Stufe Verwalten): Projekte, Tickettypen, Felder, Status, Workflows, Verknüpfungstypen, Quick Actions.
//! Ausgeführt in `planning::agent::schema_cmds` (Test `every_ticket_command_is_dispatched`).

use super::{opt, opt_null, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "tickets";

const PROJECT: Param = req("project", Kind::Str, "Project key, e.g. PAN (see list_projects)");
const TYPE: Param = req("type", Kind::Int, "Ticket type id (see tickets.schema.get)");
const COLOR: Param = opt("color", Kind::Str, "#RRGGBB");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    // ---- Ticket-Schema (#527): lesen
    Command {
        id: "tickets.schema.get",
        area: AREA,
        level: McpLevel::Read,
        expert_only: true,
        summary: "Read the full schema of a ticket project with ids: statuses, ticket types with fields (kind, options, required, default), allowed parent types, workflow statuses and transitions (required fields, conditions, values to set), quick actions with their parameters, and the global link types.",
        params: &[PROJECT],
    },
    // ---- Projekte
    Command {
        id: "tickets.project.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Create a ticket project linked to your session's project (needs Manage there and the user's switch \"Create projects\"; it starts empty, add statuses and types with the other commands).",
        params: &[req("key", Kind::Str, "Project key, 2-10 letters/digits"), req("name", Kind::Str, "Name"), opt("description", Kind::Str, "Description"), COLOR],
    },
    Command {
        id: "tickets.project.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Change a ticket project: name, description, color, sprints and versions on/off. The key, the working folder and agent access are never changed by agents.",
        params: &[
            PROJECT,
            opt("name", Kind::Str, "New name"),
            opt("description", Kind::Str, "New description"),
            COLOR,
            opt("use_sprints", Kind::Bool, "Use sprints"),
            opt("use_versions", Kind::Bool, "Use versions and milestones"),
        ],
    },
    // ---- Tickettypen
    Command {
        id: "tickets.type.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Create a ticket type in a project (with the built-in fields description, due date and labels).",
        params: &[PROJECT, req("name", Kind::Str, "Name"), opt("icon", Kind::Str, "Icon name (see tickets.schema.get) or lucide:<name>"), COLOR, opt("workflow", Kind::Bool, "Has a status workflow (default true)")],
    },
    Command {
        id: "tickets.type.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Rename a ticket type or change its icon or color.",
        params: &[TYPE, opt("name", Kind::Str, "New name"), opt_null("icon", Kind::Str, "Icon; null removes it"), COLOR],
    },
    Command {
        id: "tickets.type.reorder",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set the order of the ticket types of a project (all type ids of the project).",
        params: &[PROJECT, req("types", Kind::IntList, "All type ids in the new order")],
    },
    Command {
        id: "tickets.type.set_parents",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set which ticket types may be parents of this type (hierarchy).",
        params: &[TYPE, req("parents", Kind::IntList, "Type ids of the allowed parents (empty: none)")],
    },
    // ---- Felder
    Command {
        id: "tickets.field.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Add a field to a ticket type. kind: text, rich, checkbox, dropdown, number, ticket, terminal, version, milestone, date, datetime, multi, external_id (an External ID: free text up to 100 characters, unique per project, one per type, optional url_template with {id} that makes it a link). options: values [{name, color}] for dropdown/multi, min/max/decimals/unit for number, max_length for text, rows for rich, target_types for ticket.",
        params: &[
            TYPE,
            req("name", Kind::Str, "Field name"),
            req("kind", Kind::Str, "Field kind"),
            opt("required", Kind::Bool, "Must be filled in"),
            opt("options", Kind::Object, "Options of the kind (see summary)"),
            opt("default", Kind::Any, "Default value (not for reference kinds)"),
            opt("help", Kind::Str, "Help text"),
            opt("section", Kind::Str, "Section (group) in the ticket"),
            opt("show_on_card", Kind::Bool, "Show on the board card"),
            opt("url_template", Kind::Str, "Only kind external_id: link template with {id}, e.g. https://tracker.example/issue/{id}"),
        ],
    },
    Command {
        id: "tickets.field.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Change a field: name, required, options (removing a dropdown value that tickets use is refused), default, help, section, show on card. The kind cannot change; built-in fields only allow help, section and show_on_card.",
        params: &[
            req("field", Kind::Int, "Field id (see tickets.schema.get)"),
            opt("name", Kind::Str, "New name"),
            opt("required", Kind::Bool, "Must be filled in"),
            opt("options", Kind::Object, "All options (replaces them; keep the ids of existing values)"),
            opt_null("default", Kind::Any, "Default value; null removes it"),
            opt("help", Kind::Str, "Help text"),
            opt("section", Kind::Str, "Section"),
            opt("show_on_card", Kind::Bool, "Show on the board card"),
        ],
    },
    Command {
        id: "tickets.field.reorder",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set the order of the fields of a ticket type (built-in fields stay on top).",
        params: &[TYPE, req("fields", Kind::IntList, "All field ids in the new order")],
    },
    // ---- Status
    Command {
        id: "tickets.status.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Create a status in a project. category: todo, progress or done.",
        params: &[PROJECT, req("name", Kind::Str, "Name"), req("category", Kind::Str, "todo, progress or done"), COLOR],
    },
    Command {
        id: "tickets.status.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Rename a status or change its color or category.",
        params: &[req("status", Kind::Int, "Status id"), opt("name", Kind::Str, "New name"), COLOR, opt("category", Kind::Str, "todo, progress or done")],
    },
    Command {
        id: "tickets.status.reorder",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set the order of the statuses of a project.",
        params: &[PROJECT, req("statuses", Kind::IntList, "All status ids in the new order")],
    },
    // ---- Workflows
    Command {
        id: "tickets.workflow.enable",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Switch the status workflow of a ticket type on.",
        params: &[TYPE],
    },
    Command {
        id: "tickets.workflow.disable",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Switch the status workflow of a ticket type off (removes its statuses and transitions). Refused while tickets of the type have a status - agents never discard values.",
        params: &[TYPE],
    },
    Command {
        id: "tickets.workflow.set_statuses",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Choose the statuses of a type's workflow (order = list order). Removing a status that tickets of the type use is refused.",
        params: &[TYPE, req("statuses", Kind::IntList, "Status ids of the project")],
    },
    Command {
        id: "tickets.workflow.set_transition",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Allow (or change) the transition from one status to another, with fields required in the transition dialog, conditions [{field_id, op, value, allow}] (op: eq, ne, gt, ge, lt, le, in, not_in, is_empty, is_not_empty) and values to set [{field_id, value}]. Once a type has transitions, only those are allowed.",
        params: &[
            TYPE,
            req("from", Kind::Int, "Status id"),
            req("to", Kind::Int, "Status id"),
            opt("required_fields", Kind::IntList, "Field ids that must be filled in"),
            opt("conditions", Kind::ObjectList, "Conditions"),
            opt("set_values", Kind::ObjectList, "Values to set"),
        ],
    },
    Command {
        id: "tickets.workflow.remove_transition",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Remove the transition from one status to another.",
        params: &[TYPE, req("from", Kind::Int, "Status id"), req("to", Kind::Int, "Status id")],
    },
    Command {
        id: "tickets.workflow.replace_transitions",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Replace all transitions of a type at once (objects like in set_transition with from_status_id and to_status_id; empty list: every transition allowed).",
        params: &[TYPE, req("transitions", Kind::ObjectList, "[{from_status_id, to_status_id, required_fields, conditions, set_values}]")],
    },
    Command {
        id: "tickets.workflow.allow_all",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Allow every transition between the statuses of the type's workflow.",
        params: &[TYPE],
    },
    // ---- Relationen (Verknüpfungstypen, global)
    Command {
        id: "tickets.link_type.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Create a link type (relation; global for all projects, needs Manage in General). target_kind: ticket (default), url or branch.",
        params: &[
            req("name_out", Kind::Str, "Name of the forward direction, e.g. blocks"),
            opt("name_in", Kind::Str, "Name of the backward direction, e.g. is blocked by (tickets, not symmetric)"),
            opt("symmetric", Kind::Bool, "Same name in both directions"),
            opt("target_kind", Kind::Str, "ticket, url or branch"),
        ],
    },
    Command {
        id: "tickets.link_type.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Rename a link type or make it (not) symmetric.",
        params: &[req("link_type", Kind::Int, "Link type id"), opt("name_out", Kind::Str, "Forward name"), opt("name_in", Kind::Str, "Backward name"), opt("symmetric", Kind::Bool, "Symmetric")],
    },
    Command {
        id: "tickets.link_type.reorder",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set the order of the link types.",
        params: &[req("link_types", Kind::IntList, "All link type ids in the new order")],
    },
    // ---- Quick Actions
    Command {
        id: "tickets.quick_action.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Add a quick action (button) to a ticket type. action create_ticket: params {ticket_type_id, relation: {link_type_id, direction: out|in}, defaults: [{field_id: \"title\" or id, value}]}; action change_status: params {to_status_id, set_values: [{field_id, value}]}. Actions that start sessions are never created by agents.",
        params: &[TYPE, req("name", Kind::Str, "Button text"), req("action", Kind::Str, "create_ticket or change_status"), req("params", Kind::Object, "Parameters of the action")],
    },
    Command {
        id: "tickets.quick_action.update",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Rename a quick action or replace its parameters (the action kind stays; actions that start sessions cannot be changed by agents).",
        params: &[req("quick_action", Kind::Int, "Quick action id"), opt("name", Kind::Str, "New button text"), opt("params", Kind::Object, "New parameters")],
    },
    Command {
        id: "tickets.quick_action.reorder",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Set the order of the quick actions of a ticket type.",
        params: &[TYPE, req("quick_actions", Kind::IntList, "All quick action ids of the type in the new order")],
    },
    Command {
        id: "tickets.quick_action.duplicate",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: true,
        summary: "Duplicate a quick action (the copy is placed right after it).",
        params: &[req("quick_action", Kind::Int, "Quick action id")],
    },
];
