//! The request scope table bound to live repositories. Re-exports only.

mod pinned_repos;

pub(crate) use pinned_repos::PinnedRepos;

#[cfg(test)]
mod tests;
