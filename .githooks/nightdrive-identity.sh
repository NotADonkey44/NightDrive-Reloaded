# Shared by the commit and push hooks. Author and committer use the same identity.
#
# Nothing is hardcoded here: the owner, the commit identity and the push target
# are read from repository-local git config, so a fresh clone of this project is
# not tied to any particular account or hosting location. Configure it once per
# checkout with `cargo xtask install-hooks`, or by hand:
#
#   git config nightdrive.owner           <github-login>
#   git config user.email                 <commit-email>
#   git config nightdrive.pushUrl         <https clone URL to allow>
#
# With no configuration the hooks still enforce the rules that protect the
# history and the asset policy; they simply have no fixed identity to compare
# against, which they report rather than guess.

owner=$(git config --get nightdrive.owner || true)
identity=$(git config --get user.email || true)
url=$(git config --get nightdrive.pushUrl || true)

reject() { printf '%s\n' "Night Drive: $*" >&2; exit 1; }
