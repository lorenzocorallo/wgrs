#!/bin/bash
# Replaces the pre-release `preview` on GitHub with the files in a directory. CI does it for every commit
# on main, one after the other. Usage: packaging/publish.sh DIRECTORY
set -euo pipefail

version=$(packaging/version)
commit=$(git rev-parse HEAD)
url=https://github.com/$GITHUB_REPOSITORY

# Somebody may repeat an old run.
if ! git merge-base --is-ancestor "$commit" origin/main; then
  echo "$commit is not on main any more"
  exit
fi
if published=$(git rev-parse --quiet --verify 'refs/tags/preview^{commit}') &&
  [[ $published != "$commit" ]] && git merge-base --is-ancestor "$commit" "$published"; then
  echo "$published is newer and already published"
  exit
fi

notes="Packages of commit [\`${commit:0:7}\`]($url/commit/$commit), for x86_64. [How to install them]($url#install)

Every change replaces this release. The last ones:

$(git log -20 --format="- %s ([\`%h\`]($url/commit/%H))")"

# Everything is uploaded before anybody sees it. Then the old release makes way for the new one, and
# install.sh waits if it comes in between. The tag comes and goes with the release.
gh release delete preview-next --yes 2>/dev/null || true # of a run that failed
gh release create preview-next --draft --prerelease --target "$commit" \
  --title "Preview $version" --notes "$notes" "$1"/*
gh release delete preview --yes || true # there is none the first time
gh api --silent --method DELETE "repos/$GITHUB_REPOSITORY/git/refs/tags/preview" || true
# Without this step there is no release at all, so do not give up at the first error.
for attempt in 1 2 3 4 5; do
  gh release edit preview-next --tag preview --target "$commit" --draft=false && exit
  sleep $((attempt * 5))
done
exit 1
