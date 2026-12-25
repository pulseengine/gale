#!/usr/bin/env bash
# Fetch the gust:os files that people examined, and refuse any others. Pushes nothing.
# Called by both jobs of .github/workflows/gustos-publish.yml, "dry run" and "publish".
#
#   tools/fetch-examined-package.sh "dry run"|publish <empty folder>
#
# Env: VERSION, RUN, ATTEMPT, LIST_SHA256 (the inputs), GITHUB_REF, GITHUB_REPOSITORY,
# GH_TOKEN; XTASK names another way to start xtask. What the files may be is said in one place, `cargo xtask check gustos-package`.
set -euo pipefail
die() { echo "::error::$1"; exit 1; }

MODE="${1:-}"
DIR="${2:?folder}"
WORKFLOW=.github/workflows/gustos-publish.yml

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "version '$VERSION' is not like 0.11.0"
[[ "$RUN" =~ ^[0-9]+$ ]] || die "run is not a number"
[[ "$ATTEMPT" =~ ^[0-9]+$ ]] || die "attempt is not a number"
[[ "$LIST_SHA256" =~ ^[0-9a-f]{64}$ ]] || die "list_sha256 is not a sha256"

# The commit comes from what is checked out, never from an input.
commit="$(git rev-parse HEAD)"
case "$MODE" in
    publish)
        [ "$GITHUB_REF" = "refs/tags/v$VERSION" ] || die "publish: start this run on the tag v$VERSION, not on $GITHUB_REF"
        branch=main ;;
    "dry run") # also on a branch, against a run of that branch
        case "$GITHUB_REF" in
            refs/heads/*) branch="${GITHUB_REF#refs/heads/}" ;;
            "refs/tags/v$VERSION") branch=main ;;
            *) die "dry run: neither a branch nor the tag v$VERSION: $GITHUB_REF" ;;
        esac ;;
    *) die "mode '$MODE' is neither 'dry run' nor 'publish'" ;;
esac

# The attempt, not the run: the run reports only its latest attempt. No pull request: its
# run builds a merge commit but reports the head of the branch, and it may be a fork's.
have="$(gh api "repos/$GITHUB_REPOSITORY/actions/runs/$RUN/attempts/$ATTEMPT" \
    --jq '[.head_sha, .conclusion, .path, .head_repository.full_name, .head_branch, .event] | join(" ")')"
want="$commit success $WORKFLOW $GITHUB_REPOSITORY $branch"
[ "$have" = "$want push" ] || [ "$have" = "$want workflow_dispatch" ] \
    || die "run $RUN, attempt $ATTEMPT is not a green push or manual run of this workflow on $branch at $commit. It is: $have"

# 404 = free. 200 = published, and a version is never replaced. Anything else: not known.
for part in "" -exec -log -spawn -time -timer; do
    name="${GITHUB_REPOSITORY%%/*}/gale-nano$part"
    token="$(curl -sS --max-time 30 "https://ghcr.io/token?service=ghcr.io&scope=repository:$name:pull" | jq -r .token)"
    code="$(curl -sS --max-time 30 -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $token" \
        -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.oci.image.index.v1+json' \
        "https://ghcr.io/v2/$name/manifests/$VERSION")"
    case "$code" in
        404) echo "free: $name:$VERSION" ;;
        200) die "$name:$VERSION is published already" ;;
        *) die "cannot tell whether $name:$VERSION is published (HTTP $code)" ;;
    esac
done

[ -z "$(ls -A "$DIR" 2>/dev/null)" ] || die "$DIR is not empty"
gh run download "$RUN" --repo "$GITHUB_REPOSITORY" --name "gustos-package-$ATTEMPT" --dir "$DIR"
echo "$LIST_SHA256  $DIR/checked.sha256" | sha256sum -c -
${XTASK:-cargo xtask} check gustos-package --module "$DIR"
echo "::notice::$MODE: the examined files of run $RUN, attempt $ATTEMPT, commit $commit, for version $VERSION"
