#!/bin/sh
# Writes dummy credentials under $HOME, as if `claude`, `codex login` or `agy`
# had just been run. Used only by demo.tape; never run it on a real home
# directory. agy's login goes to its token file, so run it with
# AGY_CLI_FORCE_FILE_TOKEN_STORAGE set, as credhop must be.
#
# Usage: fake-login.sh claude|codex|agy <user> [<days the Claude login lasts>]
set -eu

tool=$1
user=$2
email="$user@example.com"

case $tool in
claude)
	login_expires_ms=$((($(date +%s) + ${3:-30} * 86400) * 1000))
	mkdir -p "$HOME/.claude"
	printf '{"claudeAiOauth":{"accessToken":"demo-%s","refreshTokenExpiresAt":%s}}\n' \
		"$user" "$login_expires_ms" >"$HOME/.claude/.credentials.json"
	printf '{"oauthAccount":{"accountUuid":"%s","organizationUuid":"demo","emailAddress":"%s"}}\n' \
		"$user" "$email" >"$HOME/.claude.json"
	;;
codex)
	payload=$(printf '{"sub":"%s","email":"%s"}' "$user" "$email" | base64 -w0 | tr '+/' '-_' | tr -d '=')
	mkdir -p "$HOME/.codex"
	printf '{"tokens":{"account_id":"demo","id_token":"e30.%s.sig"}}\n' "$payload" >"$HOME/.codex/auth.json"
	;;
agy)
	mkdir -p "$HOME/.gemini/antigravity-cli"
	printf '{"token":{"access_token":"demo-%s"},"id_token_email":"%s"}\n' \
		"$user" "$email" >"$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
	;;
esac
chmod 600 "$HOME"/.claude/.credentials.json "$HOME"/.codex/auth.json \
	"$HOME"/.gemini/antigravity-cli/antigravity-oauth-token 2>/dev/null || true

# Erase the command line that ran this script, so it does not show in the recording.
printf '\033[1A\033[2K'
