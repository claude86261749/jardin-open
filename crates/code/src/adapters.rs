//! Small bridges to the readers in jardin-agents.

use jardin_agents::agylog;

/// The email agy last said it signed in as, in a log's text.
pub fn agy_log_email(text: &str) -> Option<String> {
    agylog::parse(text.lines(), None, None).email
}
