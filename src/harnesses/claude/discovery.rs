use super::{Access, NAME, TARGET};
use crate::core::contract::*;
use crate::core::discovery;
use crate::core::{Binding, Implementation, Output, Target};
use serde_json::{Value, json};

pub const DISCOVERY: Binding = Binding::new(
    "bindings",
    "Report version, bindings and session availability as JSON",
    "claude --version and harness registry",
    &Implementation::discovery(Target::Global(|args| {
        let installed = super::installed()?;
        let (args, sdk) = match args {
            [rest @ .., flag, dir] if flag == "--sdk" => {
                (rest, Some(super::interfaces::sdk::available(dir)))
            }
            _ => (args, None),
        };
        let (row, path) = super::resolve(args)?;
        let socket = path.map(|path| {
            super::RUNTIME_REVISION.allows_cli(&installed)
                && super::inspector::probe(path, row.as_ref().and_then(|r| r["pid"].as_u64()))
                    .is_ok()
        });
        Ok(Output::Json(report(&installed, row.as_ref(), socket, sdk)))
    })),
)
.derived()
.bind(Contract::read(
    "bindings",
    || {
        vec![
            option("instance", "ID"),
            option("socket", "PATH"),
            option("sdk", "PACKAGE_DIR"),
        ]
    },
    Shape::Object(&[]),
));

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
}
