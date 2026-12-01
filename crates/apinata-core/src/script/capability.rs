//! What a collection's scripts may reach beyond the sandbox, as the user granted it.

use std::path::PathBuf;

use super::ScriptPhase;

/// What a collection's scripts may do with its files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptFs {
    /// No file access.
    #[default]
    Off,
    /// Read files beneath the collection root.
    Read,
    /// Read beneath the root and write beneath this folder, relative to the root.
    ReadWrite(PathBuf),
}

/// A capability beyond the sandbox that a script asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ScriptCapability {
    /// Loading the collection's packages.
    Packages,
    /// Reading or writing the collection's files.
    Files,
}

/// Why a script's use of a capability was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RefusalReason {
    /// The collection has not been granted the capability.
    NotGranted,
    /// The grant reads only, and the script tried to write.
    ReadOnly,
    /// The path is outside what the grant reaches.
    Path,
    /// The write would have put a secret value in a file.
    Secret,
    /// The call went over a size limit.
    Limit,
    /// A script or a module it loads changed since a human allowed grants.
    Unreviewed,
}

/// One refusal of a script's capability use, kept even when the script caught the error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CapabilityRefusal {
    capability: ScriptCapability,
    phase: ScriptPhase,
    reason: RefusalReason,
}

impl CapabilityRefusal {
    pub(crate) fn new(
        capability: ScriptCapability,
        phase: ScriptPhase,
        reason: RefusalReason,
    ) -> Self {
        CapabilityRefusal {
            capability,
            phase,
            reason,
        }
    }

    /// The capability the script asked for.
    pub fn capability(&self) -> ScriptCapability {
        self.capability
    }

    /// The phase whose script asked.
    pub fn phase(&self) -> ScriptPhase {
        self.phase
    }

    /// Why it was refused.
    pub fn reason(&self) -> RefusalReason {
        self.reason
    }

    /// The command-line flag that would have allowed this, as a hint line; `None` when no flag helps.
    pub fn cli_hint(&self) -> Option<&'static str> {
        use RefusalReason::*;
        use ScriptCapability::*;
        match (self.capability, self.reason) {
            (Packages, NotGranted) => {
                Some("pass --allow-packages to let scripts load packages from node_modules")
            }
            (Files, NotGranted) => {
                Some("pass --allow-fs to let scripts read files in the collection")
            }
            (Files, ReadOnly) => {
                Some("pass --allow-fs-write <DIR> to let scripts write inside DIR")
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(capability: ScriptCapability, reason: RefusalReason) -> Option<&'static str> {
        CapabilityRefusal::new(capability, ScriptPhase::PreRequest, reason).cli_hint()
    }

    #[test]
    fn each_refusal_a_flag_fixes_names_that_flag() {
        use RefusalReason::*;
        use ScriptCapability::*;
        assert_eq!(
            hint(Packages, NotGranted),
            Some("pass --allow-packages to let scripts load packages from node_modules")
        );
        assert_eq!(
            hint(Files, NotGranted),
            Some("pass --allow-fs to let scripts read files in the collection")
        );
        assert_eq!(
            hint(Files, ReadOnly),
            Some("pass --allow-fs-write <DIR> to let scripts write inside DIR")
        );
        assert_eq!(hint(Files, Unreviewed), None);
        assert_eq!(hint(Packages, Unreviewed), None);
        for reason in [Path, Secret, Limit] {
            assert_eq!(hint(Files, reason), None, "{reason:?}");
            assert_eq!(hint(Packages, reason), None, "{reason:?}");
        }
    }
}
