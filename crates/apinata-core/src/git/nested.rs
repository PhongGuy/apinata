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
pub(super) fn in_the_way_text(whose: &str, path: &str, submodule: bool) -> String {
    let has = match submodule {
        true => "a submodule at",
        false => "files in",
    };
    format!(
        "Nothing was changed: {whose} has {has} {path}, but the folder {path} on this computer is \
         a git repository of its own. Going on could change what your team has there. Move \
         everything in it to another folder, hidden files too, and leave {path} itself empty. Then \
         try again."
    )
}
