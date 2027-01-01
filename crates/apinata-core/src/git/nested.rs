//! Repositories of their own inside the collection's repository, which git does not look into.

/// The folders in what `ls-files --others -z` printed that are repositories of their own, as git
/// printed them. Only their names end in `/`.
pub(super) fn repositories(listed: &[u8]) -> Vec<Vec<u8>> {
    let names = listed
        .split(|&b| b == 0)
        .filter(|name| name.ends_with(b"/"));
    names.map(<[u8]>::to_vec).collect()
}

/// Why a move of what `whose` has stops at the repository in the folder `path`, and what to do.
/// The files there may be the person's or an old copy of the team's submodule, so neither is said.
/// When git has `tracked` files there, moving them too would delete them for the team.
pub(super) fn in_the_way_text(whose: &str, path: &str, submodule: bool, tracked: bool) -> String {
    let has = match submodule {
        true => "a submodule at",
        false => "files in",
    };
    // Without its `.git`, or elsewhere in the same repository, the rest would count as new files
    // there, and sync may run halfway.
    let advice = match tracked {
        true => format!(
            "Move {path}/.git to a folder outside your collection's git repository and leave the \
             other files in {path} where they are."
        ),
        false => format!(
            "Move everything in it to a folder outside your collection's git repository, hidden \
             files too and .git last, and leave {path} itself empty."
        ),
    };
    format!(
        "Nothing was changed: {whose} has {has} {path}, but the folder {path} on this computer is \
         a git repository of its own. Going on could change what your team has there. {advice} \
         Then try again."
    )
}
