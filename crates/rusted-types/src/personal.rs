//! Optional, operator-only workflows. No free-form browser targets, selectors,
//! contact lists or arbitrary application answers cross the guest protocol.
use crate::{privacy::sensitive, project::ProjectFile, web::plain_name};
use serde::{Deserialize, Serialize};

/// The only messaging origin supported by this adapter.
pub const MESSENGER: &str = "https://web.whatsapp.com/";

/// One claim, copied from the user's own text or explicitly corrected by them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    /// Exact project reference.
    pub source: String,
    /// One-based text line or structured entry.
    pub line: u16,
    /// Field label from the supplied file.
    pub field: String,
    /// Original text retained for comparison.
    pub original: String,
    /// Only an operator-confirmed value can populate an application.
    pub confirmed: Option<String>,
    /// Time of confirmation.
    pub at: Option<u64>,
}

/// A listing from a locally supplied directory. Only a supported HTTPS form
/// can advance to the browser. Other listings remain available for comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    /// Employer as displayed by the site.
    pub employer: String,
    /// Exact job title.
    pub title: String,
    /// Where the job is based.
    pub location: String,
    /// Literal requirements. No score predicts eligibility.
    pub requirements: Vec<String>,
    /// Canonical application page.
    #[serde(default)]
    pub url: String,
}

/// Bounded local selection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matches {
    /// Hash of the user-provided listings file.
    pub source: String,
    /// Operator's search expression.
    pub query: String,
    /// Matching entries.
    pub roles: Vec<Listing>,
}

/// A single, verified dossier field and its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// Confirmed field label.
    pub field: String,
    /// Confirmed literal value.
    pub value: String,
    /// Hash of the supporting file.
    pub source: String,
    /// Line number or structured entry.
    pub line: u16,
}

/// Exact target and payload. Never flattened into task handoffs or model input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case", deny_unknown_fields)]
pub enum Material {
    /// An individual, never a group or batch.
    Message {
        /// Exact visible contact name or number.
        contact: String,
        /// International number for disambiguation.
        number: String,
        /// Empty until the selected conversation has been verified.
        text: String,
    },
    /// One application on a supported public job board.
    Application {
        /// Job destination.
        role: Listing,
        /// All application text.
        answers: Vec<Answer>,
        /// Optional single reviewed document.
        attachment: Option<ProjectFile>,
    },
}

/// A user-selected guest browser profile plus exact material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// Dedicated, private guest profile label.
    pub profile: String,
    /// Exact data for this one destination.
    pub material: Material,
}

/// No control characters, credential values or invisible direction overrides.
#[must_use]
pub fn field_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len()<=max && s.trim()==s && !sensitive(s)
        && !s.chars().any(|c|c.is_control() || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}

/// Accept only a single ordinary Lever application URL with no parameters.
#[must_use]
pub fn application_url(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://jobs.lever.co/") else {
        return false;
    };
    let mut parts = path.split('/');
    let Some(company) = parts.next() else {
        return false;
    };
    let Some(job) = parts.next() else {
        return false;
    };
    (1..=80).contains(&company.len())
        && company
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && job.len() == 36
        && job.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
        && parts.next() == Some("apply")
        && parts.next().is_none()
}

impl Listing {
    /// List literal gaps only. Short substrings and unconfirmed claims never match.
    #[must_use]
    pub fn gaps<'a>(&'a self, facts: &[Fact]) -> Vec<&'a str> {
        self.requirements
            .iter()
            .filter(|requirement| {
                !facts
                    .iter()
                    .filter_map(|f| f.confirmed.as_deref())
                    .any(|value| {
                        value
                            .split([',', ';'])
                            .any(|v| v.trim().eq_ignore_ascii_case(requirement))
                    })
            })
            .map(String::as_str)
            .collect()
    }

    /// Validate a local listing including unsupported destinations.
    #[must_use]
    pub fn valid(&self) -> bool {
        field_text(&self.title, 160)
            && field_text(&self.employer, 120)
            && field_text(&self.location, 120)
            && (self.url.is_empty() || field_text(&self.url, 256))
            && (1..=24).contains(&self.requirements.len())
            && self.requirements.iter().all(|s| field_text(s, 160))
    }
}

impl Draft {
    /// Normal visible address for the initial visit.
    #[must_use]
    pub fn url(&self) -> &str {
        match &self.material {
            Material::Message { .. } => MESSENGER,
            Material::Application { role, .. } => &role.url,
        }
    }
    /// Validate again at the guest boundary. Require only one typed target.
    #[must_use]
    pub fn valid(&self, mode: Purpose) -> bool {
        if self.profile.is_empty()
            || self.profile.len() > 36
            || !self
                .profile
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return false;
        }
        match &self.material {
            Material::Message {
                contact,
                number,
                text,
            } => {
                field_text(contact, 96)
                    && number.strip_prefix('+').is_some_and(|s| {
                        (8..=15).contains(&s.len())
                            && !s.starts_with('0')
                            && s.bytes().all(|b| b.is_ascii_digit())
                    })
                    && (text.is_empty() && matches!(mode, Purpose::Visit | Purpose::Inspect)
                        || text.len() <= 2048 && field_text(&text.replace('\n', " "), 2048))
            }
            Material::Application {
                role,
                answers,
                attachment,
            } => {
                role.valid()
                    && application_url(&role.url)
                    && (1..=12).contains(&answers.len())
                    && answers.iter().enumerate().all(|(i, a)| {
                        field_text(&a.field, 80)
                            && field_text(&a.value, 512)
                            && !sensitive(&format!("{}: {}", a.field, a.value))
                            && a.line > 0
                            && digest(&a.source)
                            && answers[..i]
                                .iter()
                                .all(|b| !a.field.eq_ignore_ascii_case(&b.field))
                    })
                    && attachment.as_ref().is_none_or(|f| {
                        plain_name(&f.name)
                            && digest(&f.sha256)
                            && (1..=2 * 1024 * 1024).contains(&f.size)
                            && f.name.rsplit_once('.').is_some_and(|(_, s)| {
                                matches!(s.to_ascii_lowercase().as_str(), "pdf" | "txt")
                            })
                    })
            }
        }
    }
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Each purpose has a separate, short-lived human approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Open a private window for manual sign-in and target selection.
    Visit,
    /// Read only, also used after interrupted operations.
    Inspect,
    /// Disclose only reviewed fields to the visible editor or form.
    Prepare,
    /// Click once after a fresh read-back of all inputs.
    Submit,
}

impl Purpose {
    /// Short human-readable action.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Visit => "Open private window",
            Self::Inspect => "Check visible page",
            Self::Prepare => "Fill without sending",
            Self::Submit => "Submit once",
        }
    }
}

/// Fresh observations only. A successful click cannot imply confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    /// A window opened, with the operator in control.
    Opened,
    /// Exact contact or job is visible with empty inputs.
    Identified,
    /// Exact contents were observed in an unsent editor.
    Prepared,
    /// Site visibly acknowledged this particular send.
    Confirmed,
    /// The active page, contact or editor could not be established.
    Ambiguous,
    /// Manual authentication or verification is necessary.
    Intervention,
    /// No definitive confirmation after the one allowed dispatch.
    Uncertain,
}

/// A guest step for the selected draft. No raw accessibility content is returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateStep {
    /// Exact approved data.
    pub draft: Draft,
    /// One allowed mode.
    pub purpose: Purpose,
    /// Run ID with the verified preparation record for final dispatch.
    pub prepared: Option<String>,
    /// Run ID with the click marker for a read-only reconciliation.
    pub submitted: Option<String>,
}

/// A durable reservation made before an irreversible click.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    /// A hash of the destination and message, or the unique job URL.
    pub identity: String,
    /// Irreversible operation run ID.
    pub run: String,
    /// Material at the instant of decision, kept only in the private store.
    pub draft: Draft,
    /// Approval timestamp.
    pub at: u64,
    /// Time of the site acknowledgement, if ever observed.
    pub confirmed: Option<u64>,
}

/// Optional local-only dossier. Never automatically included in engineering requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Personal {
    /// Source-backed fields.
    pub facts: Vec<Fact>,
    /// Current local job search.
    pub matches: Matches,
    /// One candidate at a time.
    pub draft: Option<Draft>,
    /// Last inspected status.
    pub observed: Option<Observation>,
    /// Run proving editor contents and attachment origin.
    pub prepared: Option<String>,
    /// Durable dispatches including uncertain outcomes.
    pub submissions: Vec<Submission>,
}

/// Operator-only requests on the private tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrivateCommand {
    /// Import a user-provided reference.
    Import {
        /// Selected file hash.
        source: String,
    },
    /// Confirm or correct a single field.
    Confirm {
        /// Entry index at the reviewed revision.
        index: usize,
        /// Operator-asserted value.
        value: String,
    },
    /// Search local job listings.
    Search {
        /// Selected file hash.
        source: String,
        /// Search words.
        query: String,
    },
    /// Compose an exact application using only confirmed assertions.
    Apply {
        /// Dedicated guest profile.
        profile: String,
        /// Index in search results.
        role: usize,
        /// Requested field-value pairs, one per line.
        answers: String,
        /// Selected file digest.
        attachment: Option<String>,
    },
    /// Identify a single contact before composing.
    Contact {
        /// Dedicated guest profile.
        profile: String,
        /// Visible name.
        contact: String,
        /// Exact phone number.
        number: String,
    },
    /// Compose locally for a previously verified contact.
    Compose {
        /// Exact message body.
        text: String,
    },
    /// Clear the local draft. Submission history is retained.
    Discard,
    /// Request a one-use website approval.
    Review {
        /// Only this purpose is approved.
        purpose: Purpose,
    },
}
