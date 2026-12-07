#!/usr/bin/env bash
# 发布脚本：更新 CHANGELOG（git-cliff）-> 改版本 -> 提交 -> 签名 tag -> 推送。
#
# 用法：scripts/release.sh <版本号>        （例如 1.0.0）
#
# 硬性不变量（见 CONTRIBUTING.md）：
# - 必须在 main 分支、工作区干净；
# - tag 必须大于最新 tag，且推送后不可移动；
# - 发布提交就是 tag 指向的提交，推送后 origin/main 必须与 HEAD 相同；
# - 发布后不再向 main 提交，如需修复则发下一个 patch 版本。
set -euo pipefail

die() {
  echo "错误：$*" >&2
  exit 1
}

[[ $# -eq 1 ]] || die "用法: scripts/release.sh <版本号>（例如 1.0.0）"
version="${1#v}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "版本号不合法：$1"

root="$(git rev-parse --show-toplevel)"
cd "$root"

branch="$(git branch --show-current)"
[[ "$branch" == "main" ]] || die "必须在 main 分支发布（当前：$branch）"
[[ -z "$(git status --porcelain)" ]] || die "工作区不干净，请先提交或清理"
command -v git-cliff >/dev/null 2>&1 || die "未安装 git-cliff（见 CONTRIBUTING.md）"

if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  die "本地已存在 tag v$version"
fi
if git ls-remote --tags origin "refs/tags/v$version" | grep -q .; then
  die "远端已存在 tag v$version（tag 不可覆盖，请换新版本号）"
fi

latest="$(git describe --tags --abbrev=0 2>/dev/null || echo v0.0.0)"
top="$(printf '%s\n' "$latest" "v$version" | sort -V | tail -n1)"
[[ "$top" == "v$version" && "$latest" != "v$version" ]] \
  || die "版本必须大于最新 tag（最新：$latest）"

echo "==> 检查格式与测试"
cargo fmt --all -- --check
cargo test --workspace --all-targets

echo "==> 更新版本号：$latest -> v$version"
sed -i.bak '/^\[workspace\.package\]/,/^\[/ s/^version = ".*"$/version = "'"$version"'"/' Cargo.toml
rm -f Cargo.toml.bak
cargo check --workspace --quiet
# 版本号变更后再跑一次测试：避免硬编码版本的用例在发布提交上才失败。
cargo test --workspace --all-targets

echo "==> 生成 CHANGELOG"
git-cliff --tag "v$version" --unreleased --prepend CHANGELOG.md

echo "==> 提交发布版本"
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -m "chore(release): v$version"

echo "==> 签名 tag"
git tag -s "v$version" -m "VideoWatermark v$version"

# 校验：HEAD 就是 tag 指向的提交
tag_commit="$(git rev-parse "v$version^{commit}")"
head_commit="$(git rev-parse HEAD)"
[[ "$tag_commit" == "$head_commit" ]] || die "tag 与 HEAD 不一致"
git tag -v "v$version" >/dev/null 2>&1 || die "tag 签名校验失败"

echo "==> 推送 main 与 tag"
git push origin main
git push origin "v$version"

echo "==> 校验远端状态"
git fetch origin --tags --quiet
[[ "$(git rev-parse origin/main)" == "$head_commit" ]] || die "origin/main 未指向发布提交"
[[ "$(git describe --tags --exact-match HEAD)" == "v$version" ]] || die "HEAD 未对应最新 tag"

echo "发布完成：v$version"
echo "CI 将由 tag 触发构建并创建 Release；发布后不要再向 main 提交。"
