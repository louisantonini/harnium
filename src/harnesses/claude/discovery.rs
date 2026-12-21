use super::{Access, NAME, TARGET};
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Target, discovery, scope};
use serde_json::{Value, json};

fn discovery_args() -> Vec<clap::Arg> {
    let mut args = vec![
        option("instance", "ID")
            .help("Registered Claude session instance ID for availability checks"),
        option("socket", "PATH").help("Probe an explicit Claude inspector Unix socket path"),
        option("sdk", "PACKAGE_DIR")
            .help("Check availability of a pinned Claude Agent SDK package directory"),
    ];
    args.extend(scope::args());
    args
}

pub const DISCOVERY: Binding = Binding::new(
    "bindings",
    "Report version, bindings and session availability as JSON",
    "claude --version and harness registry",
    &Implementation::discovery(Target::Global(|args| {
        let matches = scope::parse_matches(DISCOVERY.contract.expect("bindings contract"), args)?;
        let query = scope::query_from_matches(&matches)?;
        let mut resolve_args = Vec::new();
        if let Some(id) = matches.get_one::<String>("instance") {
            resolve_args.extend(["--instance".to_owned(), id.to_owned()]);
        }
        if let Some(socket) = matches.get_one::<String>("socket") {
            resolve_args.extend(["--socket".to_owned(), socket.to_owned()]);
        }
        let sdk = matches
            .get_one::<String>("sdk")
            .map(|dir| super::interfaces::sdk::available(dir));
        let (row, path) = super::resolve(&resolve_args)?;
        let installed = super::installed()?;
        let socket = path.map(|path| {
            super::RUNTIME_REVISION.allows_cli(&installed)
                && super::inspector::probe(path, row.as_ref().and_then(|r| r["pid"].as_u64()))
                    .is_ok()
        });
        let full = report(&installed, row.as_ref(), socket, sdk);
        Ok(Output::Json(scope::apply(full, &query)?))
    })),
)
.bind(Contract::read("bindings", discovery_args, Shape::Object(&[])));

fn report(
    installed: &str,
    instance: Option<&Value>,
    socket: Option<bool>,
    sdk: Option<bool>,
) -> Value {
    let mut result = discovery::report(NAME, installed, TARGET, super::INTERFACES, |_, route| {
        let (eligible, reason) = Access {
            row: instance,
            socket,
            sdk,
        }
        .eligible(route);
        discovery::Availability {
            available: eligible,
            reason,
        }
    });
    let Value::Object(details) = json!({
        "instance_id": instance.and_then(|row| row["id"].as_str()),
        "limits": [
            "Sources describe the reference revision.",
            "Binding counts include command parameters.",
            "Inspector availability confirms access and launch revision only. UI state can change.",
            "The inspector socket grants full debugger access to anyone who can connect.",
            "Interactive session discovery reads the Claude sessions registry and cannot attach to sessions started without an opt-in --inspect-socket."
        ]
    }) else {
        unreachable!()
    };
    result.as_object_mut().unwrap().extend(details);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_version_marks_socket_routes_unavailable() {
        let r = report("other", None, None, None);
        assert_eq!(r["version_match"], false);
        assert_eq!(r["interfaces"]["discovery"]["bindings"]["available"], true);
        assert_eq!(r["interfaces"]["cli"]["logs"]["available"], Value::Null);
        assert_eq!(r["interfaces"]["runtime"]["draft"]["available"], false);
        assert_eq!(r["interfaces"]["cli"]["cli.print"]["available"], true);
        assert!(r["counts"].get("verified").is_none());
        assert!(r.get("checked_hooks").is_none());
        assert!(r.get("hook_checks").is_none());
        assert!(r.get("tested_version").is_none());
    }

    #[test]
    fn registration_metadata_and_availability_are_exposed_for_key_routes() {
        let current = report(TARGET, None, None, None);

        let bindings = &current["interfaces"]["discovery"]["bindings"];
        assert_eq!(bindings["namespace"], "discovery");
        assert_eq!(bindings["command"], "bindings");
        assert_eq!(bindings["implemented"], true);
        assert_eq!(bindings["available"], true);
        assert_eq!(bindings["implementation"]["id"], "discovery");

        let discover = &current["interfaces"]["registry"]["session.discover"];
        assert_eq!(discover["command"], "registry session discover");
        assert_eq!(discover["implemented"], true);
        assert_eq!(discover["available"], true);
        assert_eq!(discover["implementation"]["id"], "sessions-registry");

        let auth = &current["interfaces"]["cli"]["cli.auth.status"];
        assert_eq!(auth["command"], "cli auth status");
        assert_eq!(auth["implemented"], true);
        assert_eq!(auth["available"], true);
        assert_eq!(auth["implementation"]["id"], "cli");

        let agents = &current["interfaces"]["cli"]["cli.agents"];
        assert_eq!(agents["command"], "cli agents");
        assert_eq!(agents["implemented"], true);
        assert_eq!(agents["available"], true);
        assert_eq!(agents["implementation"]["id"], "cli");

        let print_entry = &current["interfaces"]["cli"]["cli.print"];
        assert_eq!(print_entry["command"], "cli print");
        assert_eq!(print_entry["implemented"], true);
        assert_eq!(print_entry["available"], true);
        assert_eq!(print_entry["contract"]["effect"], "submit");
        assert_eq!(print_entry["contract"]["output"]["mode"], "json");
        assert_eq!(print_entry["implementation"]["id"], "cli");

        let stream_entry = &current["interfaces"]["cli"]["cli.print.stream"];
        assert_eq!(stream_entry["command"], "cli print stream");
        assert_eq!(stream_entry["implemented"], true);
        assert_eq!(stream_entry["available"], true);
        assert_eq!(stream_entry["contract"]["effect"], "submit");
        assert_eq!(stream_entry["contract"]["output"]["mode"], "ndjson");
        assert_eq!(stream_entry["implementation"]["id"], "cli");
    }

    #[test]
    fn scope_parses_interleaved_flags_and_filters_parent_command_and_summary() {
        let contract = DISCOVERY.contract.expect("bindings contract");
        let parser = contract.parser();
        for id in ["instance", "socket", "sdk", "summary", "path"] {
            let arg = parser
                .get_arguments()
                .find(|a| a.get_id() == id)
                .unwrap_or_else(|| panic!("missing bindings arg {id}"));
            assert!(
                arg.get_help().is_some_and(|h| !h.to_string().trim().is_empty()),
                "missing help text for {id}"
            );
        }

        let raw: Vec<String> = [
            "cli",
            "--sdk",
            "/nonexistent-sdk",
            "--summary",
            "print",
            "--instance",
            "inst-1",
            "--socket",
            "/tmp/fake.sock",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let matches = scope::parse_matches(contract, &raw).unwrap();
        let query = scope::query_from_matches(&matches).unwrap();
        assert!(query.summary);
        assert_eq!(query.path, vec!["cli", "print"]);
        assert_eq!(matches.get_one::<String>("instance").map(String::as_str), Some("inst-1"));
        assert_eq!(matches.get_one::<String>("socket").map(String::as_str), Some("/tmp/fake.sock"));
        assert_eq!(
            matches.get_one::<String>("sdk").map(String::as_str),
            Some("/nonexistent-sdk")
        );

        let full = report(TARGET, None, None, Some(false));
        let scoped = scope::apply(
            full.clone(),
            &scope::Query {
                summary: false,
                path: vec!["cli".into(), "print".into()],
            },
        )
        .unwrap();
        assert_eq!(scoped["counts"]["commands"], 2);
        assert!(scoped["commands"].get("cli print").is_some());
        assert!(scoped["commands"].get("cli print stream").is_some());
        assert!(scoped["interfaces"]["cli"].get("cli.print").is_some());
        assert!(scoped["interfaces"]["cli"].get("cli.print.model").is_some());
        assert!(scoped["interfaces"]["cli"].get("cli.print.stream").is_some());
        assert_eq!(scoped["compatibility"], json!({"cli": {"check": "none"}}));
        assert!(scoped.get("limits").is_none());

        let summary = scope::apply(full, &query).unwrap();
        assert_eq!(summary["counts"], json!({"commands": 2}));
        assert_eq!(summary["commands"].as_array().unwrap().len(), 2);
    }
}
