#!/usr/bin/env bash
# 校验提交信息是否符合 Conventional Commits（见 CONTRIBUTING.md）。
# 用法：scripts/check-commits.sh <base-sha>
# 合并提交与 GitHub 生成的 Revert "..." 自动跳过。
set -euo pipefail

base="${1:-}"
if [[ -z "$base" ]]; then
  echo "用法: scripts/check-commits.sh <base-sha>" >&2
  exit 2
fi

pattern='^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([a-zA-Z0-9._-]+\))?!?: .+'

failed=0
while IFS= read -r subject; do
  [[ -z "$subject" ]] && continue
  if [[ "$subject" == Merge\ * || "$subject" == Revert\ \"* ]]; then
    continue
  fi
  if [[ ! "$subject" =~ $pattern ]]; then
    echo "不符合 Conventional Commits：$subject" >&2
    failed=1
  fi
done < <(git log --no-merges --format=%s "$base..HEAD")

if [[ $failed -ne 0 ]]; then
  echo "提交信息校验失败，规范见 CONTRIBUTING.md。" >&2
  exit 1
fi

echo "提交信息校验通过。"
