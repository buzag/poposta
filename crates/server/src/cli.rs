//! What the command line asks for, decided before settings are read, the
//! database is opened or the server starts.

/// Every command main.rs runs. Anything else is refused: falling through
/// would start a second server next to the running one.
const COMMANDS: &[&str] = &[
    "doctor", "dns-records", "audit", "upgrade-check", "preflight", "create-mailbox", "import-mbox", "restore-mail-files",
    "admin-key", "sign-in-link",
];

pub const HELP: &str = r#"PoPosta, a self-hosted shared-mailbox server.

Usage: poposta-server [command]

Without a command it starts the server. In the Docker image the server is
already running; run commands with: docker exec poposta poposta-server <command>

Checks (these only read; exit 0 ok, 1 warnings, 2 problems):
  doctor [--no-dns] [--json]            Health of the installation
  dns-records [--domain d] [--json]     DNS records each mail domain needs
  audit [--json]                        Security review
  upgrade-check [--json]                Newer releases and how to upgrade
  preflight [--hostname h] [--domain d] [--json]
                                        Is a machine ready for PoPosta

Mailboxes and backup:
  create-mailbox <address> [--name "Name"] [--manager <email>]
                                        Create a shared mailbox
  import-mbox <address> <file.mbox> [--label "Name"]
              [--include-spam-and-trash] [--dry-run]
                                        Import an mbox file into a mailbox
  restore-mail-files [backup]           Bring back mail files from a backup

Admin access (these print a secret):
  admin-key [--email <admin>] [--name <name>] [--expires-days <n>]
                                        A new admin key
  sign-in-link [--email <email>]        One-time browser sign-in link

  --version                             The running version
  --help                                This text

More: https://poposta.com/configure.md
"#;

#[derive(Debug, PartialEq)]
pub enum Ask {
    Help,
    Version,
    Unknown(String),
    /// Start the server, or run the command.
    Run,
}

/// `args` without the program name.
pub fn ask(args: &[String]) -> Ask {
    let Some(first) = args.first().map(String::as_str) else { return Ask::Run };
    // Also after a command (`create-mailbox --help`): never run it then.
    if first == "help" || args.iter().any(|a| a == "--help" || a == "-h") {
        return Ask::Help;
    }
    match first {
        "--version" | "version" => Ask::Version,
        // For developers and the container's setup: accepted, not in the help.
        "seed" => Ask::Run,
        c if COMMANDS.contains(&c) || c.starts_with("stalwart-") => Ask::Run,
        c => Ask::Unknown(c.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(line: &str) -> Ask {
        ask(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn help_never_runs_anything() {
        for line in ["--help", "-h", "help", "doctor --help", "create-mailbox info@example.com --help", "seed -h"] {
            assert_eq!(of(line), Ask::Help, "{line}");
        }
    }

    #[test]
    fn unknown_commands_do_not_start_a_server() {
        for line in ["docter", "--port 80", "Doctor", "serve"] {
            assert!(matches!(of(line), Ask::Unknown(_)), "{line}");
        }
    }

    #[test]
    fn commands_and_the_server_still_run() {
        for line in ["", "doctor --json", "stalwart-service-account", "seed"] {
            assert_eq!(of(line), Ask::Run, "{line}");
        }
        assert_eq!(of("--version"), Ask::Version);
        assert_eq!(of("version"), Ask::Version);
    }

    #[test]
    fn help_names_every_command() {
        for c in COMMANDS {
            assert!(HELP.contains(&format!("\n  {c} ")), "{c}");
        }
    }
}
