#!/bin/sh
# A source archive may have no Git metadata or be nested inside another checkout.
set -eu
unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE
export GIT_OPTIONAL_LOCKS=0
if ! git ls-files --error-unmatch -- Cargo.toml >/dev/null 2>&1 || ! revision=$(git rev-parse --short=10 HEAD 2>/dev/null); then
    echo unknown
    exit 0
fi
if [ -n "$(git status --porcelain --untracked-files=normal -- .)" ]; then
    changes=$(
        {
            git diff --no-ext-diff --binary HEAD -- .
            git ls-files --others --exclude-standard -z -- .
            git ls-files --others --exclude-standard -z -- . | xargs -0 sh -c '
                for file do
                    if [ -L "$file" ]; then readlink "./$file"
                    elif [ -f "$file" ]; then git hash-object -- "$file"
                    fi
                done
            ' sh
        } | git hash-object --stdin
    )
    revision="$revision-dirty-$(printf %.8s "$changes")"
fi
echo "$revision"
