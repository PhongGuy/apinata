//! The outcome of checking one response against its contract.

/// What a contract check found for one response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractReport {
    /// The matched operation, such as `GET /pets/{}`, when one was found.
    pub operation: Option<String>,
    /// How the operation was found; `None` when none was.
    pub matched_by: Option<MatchedBy>,
    /// The checks run, in the order they were made.
    pub checks: Vec<ContractCheck>,
}

/// The rule that tied a request to its operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MatchedBy {
    /// The import record of the request's file names the operation.
    Recorded,
    /// The written URL's method and path are the operation's own.
    Key,
    /// The sent URL's path fits the operation's path template.
    PathTemplate,
}

/// One check of a response against the matched operation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractCheck {
    /// What was checked.
    pub kind: ContractCheckKind,
    /// How the check came out.
    pub verdict: ContractVerdict,
    /// Each way the response broke the contract; empty unless the verdict is `Fail`.
    pub failures: Vec<SchemaFailure>,
}

/// The part of the response a check covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContractCheckKind {
    /// Finding the operation the request belongs to.
    Operation,
    /// Whether the status code is documented.
    Status,
    /// Whether the `Content-Type` is documented for that status.
    ContentType,
    /// Whether the required response headers are present.
    Headers,
    /// Whether the body matches the documented schema.
    Body,
}

/// A check's outcome. Anything that was not fully checked is `Skipped`, never a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContractVerdict {
    /// The response meets this part of the contract.
    Pass,
    /// The response breaks this part of the contract.
    Fail,
    /// The check could not be decided.
    Skipped {
        /// Why, in plain words.
        reason: String,
        /// The schema location that stopped the check, when one did.
        schema_path: Option<String>,
    },
}

/// One place where the response broke the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaFailure {
    /// A JSON pointer into the response body, empty for the body itself.
    pub instance_path: String,
    /// A JSON pointer into the description at the keyword that failed.
    pub schema_path: String,
    /// What is wrong, in plain words.
    pub reason: String,
}
