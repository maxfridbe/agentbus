#!/usr/bin/env bash
# agy_statusline.sh - Antigravity CLI (agy) status line + agent bus title sync.
# Shows model, context bar, weekly quota bar (gemini-weekly / 3p-weekly), session name, cwd (+ git branch), and disk.
# One line when it fits terminal_width, two lines otherwise.
# Keeps the agent bus inbox synced with the conversation's title via rename.sh.
set -uo pipefail

input="$(cat)"

reset="\033[0m"
dim="\033[2m"
bold="\033[1m"
c_green="\033[32m"
c_yellow="\033[33m"
c_red="\033[31m"
c_cyan="\033[36m"
c_magenta="\033[35m"

bar() {
  local pct=$1 width=$2 filled empty i out=""
  filled=$(( pct * width / 100 ))
  [ "$filled" -lt 0 ] && filled=0
  [ "$filled" -gt "$width" ] && filled=$width
  empty=$(( width - filled ))
  for (( i=0; i<filled; i++ )); do out+="█"; done
  for (( i=0; i<empty; i++ )); do out+="░"; done
  printf '%s' "$out"
}

color_for() {
  local pct=$1
  if [ "$pct" -ge 80 ]; then printf '%s' "$c_red"
  elif [ "$pct" -ge 50 ]; then printf '%s' "$c_yellow"
  else printf '%s' "$c_green"
  fi
}

slugify() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -cs 'a-z0-9-' '-' | sed 's/^-*//; s/-*$//' | cut -c1-40
}

# Parse JSON fields in a single jq invocation (one field per line so empty fields are preserved)
mapfile -t fields < <(
  jq -r '
    (.model.display_name // .model.id // "unknown") as $model |
    ($model | ascii_downcase) as $ml |
    (
      if (.quota // null) | type == "object" then
        (.quota | to_entries) as $entries |
        (
          (if ($ml | test("claude|gpt|openai")) then
            [$entries[] | select((.key | ascii_downcase | test("week")) and (.key | ascii_downcase | test("3p|claude|gpt")))]
          else
            [$entries[] | select((.key | ascii_downcase | test("week")) and (.key | ascii_downcase | test("gemini")))]
          end)
          + [$entries[] | select(.key | ascii_downcase | test("week"))]
          + [$entries[] | select(.value.remaining_fraction != null)]
        ) | .[0].value.remaining_fraction // ""
      else "" end
    ) as $wrem |
    [
      $model,
      ((.context_window.used_percentage // "") | tostring),
      (.workspace.current_dir // .cwd // ""),
      ((.conversation_title // "") | gsub("[\r\n]+"; " ")),
      (.conversation_id // .session_id // ""),
      ($wrem | tostring),
      ((.terminal_width // "") | tostring)
    ] | .[]
  ' <<<"$input" 2>/dev/null
)

model="${fields[0]:-unknown}"
ctx_used="${fields[1]:-}"
cwd="${fields[2]:-}"
conv_title="${fields[3]:-}"
conv_id="${fields[4]:-}"
week_rem="${fields[5]:-}"
term_width="${fields[6]:-}"

# If agy omitted conversation_title from the JSON payload, look it up via `agy conversations list` (cached 30s)
if [ -z "$conv_title" ] && [ -n "$conv_id" ]; then
  cache_file="/tmp/agy-title-${USER:-$(id -u)}-${conv_id}"
  now="$(date +%s)"
  cache_mtime=0
  [ -f "$cache_file" ] && cache_mtime="$(stat -c %Y "$cache_file" 2>/dev/null || echo 0)"
  if [ -f "$cache_file" ] && [ $(( now - cache_mtime )) -lt 30 ]; then
    conv_title="$(cat "$cache_file" 2>/dev/null || true)"
  else
    conv_title="$(agy conversations list 2>/dev/null | awk -v id="$conv_id" '$1 == id { sub(/^[^ ]+ +[0-9.]+ [A-Za-z]+ +[0-9-]+ [0-9:]+ +[^ ]+ +/, ""); print; exit }')"
    printf '%s' "$conv_title" > "$cache_file" 2>/dev/null || true
  fi
fi

# Find the ancestor agy process registered on the agent bus (if any)
base_inbox="${HOME}/.cache/agent-inbox"
agent_pid=""
inbox_dir="$base_inbox"
p="$PPID"
while [ "${p:-1}" -gt 1 ]; do
  if [ -f "$base_inbox/space-$p" ] && [ "$(cat "$base_inbox/space-$p" 2>/dev/null)" = "work" ]; then
    cand_dir="$base_inbox/work"
  else
    cand_dir="$base_inbox"
  fi
  if [ -f "$cand_dir/pid-$p" ]; then
    agent_pid="$p"
    inbox_dir="$cand_dir"
    break
  fi
  p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
done

# Sync the session slug with the agent bus inbox when conversation_title is known/changed
session=""
title_slug=""
if [ -n "$conv_title" ]; then
  title_slug="$(slugify "$conv_title")"
fi

if [ -n "$agent_pid" ]; then
  cur_inbox="$(cat "$inbox_dir/pid-$agent_pid" 2>/dev/null || true)"
  cur_title="$(cat "$inbox_dir/title-$agent_pid" 2>/dev/null || true)"
  if [ -n "$title_slug" ] && [ "$conv_title" != "$cur_title" ] && [ -x "$HOME/.config/rabbitmq/bin/rename.sh" ]; then
    lock_dir="/tmp/agy-rename-lock-${agent_pid}"
    if mkdir "$lock_dir" 2>/dev/null; then
      (
        trap 'rmdir "$lock_dir" 2>/dev/null || true' EXIT
        "$HOME/.config/rabbitmq/bin/rename.sh" --pid "$agent_pid" --title "$conv_title" "$title_slug" >/dev/null 2>&1 || true
      ) </dev/null >/dev/null 2>&1 &
    fi
    session="$title_slug"
  elif [ -n "$cur_inbox" ]; then
    # (v2: the inbox's alias; a v1 inbox's last word)
    session="$(cat "$inbox_dir/alias-$cur_inbox" 2>/dev/null || true)"
    [ -n "$session" ] || session="${cur_inbox##*.}"
  fi
fi

if [ -z "$session" ]; then
  if [ -n "$title_slug" ]; then
    session="$title_slug"
  else
    session="new"
  fi
fi

# ---- Part 1: Model | Context bar | Weekly quota bar ----
line1="${c_cyan}${model}${reset}"

if [ -n "$ctx_used" ]; then
  pct="$(printf '%.0f' "$ctx_used" 2>/dev/null || echo 0)"
  col="$(color_for "$pct")"
  ctx_bar="$(bar "$pct" 15)"
  line1+="  ${dim}|${reset} ${dim}ctx${reset} ${col}${ctx_bar} ${pct}%${reset}"
fi

if [ -n "$week_rem" ]; then
  wpct="$(awk -v r="$week_rem" 'BEGIN { v = int((1.0 - r) * 100 + 0.5); if (v < 0) v = 0; if (v > 100) v = 100; print v }')"
  wcol="$(color_for "$wpct")"
  wbar="$(bar "$wpct" 10)"
  line1+="  ${dim}|${reset} ${dim}7d${reset} ${wcol}${wbar} ${wpct}%${reset}"
fi

# ---- Part 2: Session name | CWD (relative to ~) | Git branch | Disk ----
if [ -n "$cwd" ]; then
  case "$cwd" in
    "$HOME") path="~" ;;
    "$HOME"/*) path="~${cwd#$HOME}" ;;
    *) path="$cwd" ;;
  esac
else
  path="?"
fi

line2="${c_yellow}${bold}${session}${reset}  ${dim}|${reset} ${c_magenta}${path}${reset}"

if [ -n "$cwd" ] && git -C "$cwd" --no-optional-locks rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  branch="$(git -C "$cwd" --no-optional-locks symbolic-ref --short HEAD 2>/dev/null || git -C "$cwd" --no-optional-locks rev-parse --short HEAD 2>/dev/null || true)"
  if [ -n "$branch" ]; then
    line2+=" ${dim}(${branch})${reset}"
  fi
fi

disk_line="$(df -Pk "${HOME:-/}" 2>/dev/null | awk 'NR==2 {print $3, $4}')"
if [ -n "$disk_line" ]; then
  d_used_k=${disk_line% *}
  d_avail_k=${disk_line#* }
  d_total_k=$(( d_used_k + d_avail_k ))
  if [ "$d_total_k" -gt 0 ]; then
    dpct=$(( (d_used_k * 100 + d_total_k / 2) / d_total_k ))
    dcol="$(color_for "$dpct")"
    free_gb=$(( d_avail_k / 1048576 ))
    line2+="  ${dim}|${reset} ${dcol}${dpct}%${reset} ${dim}${free_gb}G free${reset}"
  fi
fi

# ---- Output: one line if it fits terminal_width, two lines otherwise ----
cols="$term_width"
[ -z "$cols" ] && cols="${COLUMNS:-}"
[ -z "$cols" ] && cols="$(tput cols 2>/dev/null || true)"
[ -z "$cols" ] && cols=100

combined="${line1}  ${dim}|${reset} ${line2}"
plain_len="$(printf '%b' "$combined" | sed -E 's/\x1b\[[0-9;]*m//g' | wc -m)"

if [ "$plain_len" -le "$cols" ]; then
  printf '%b\n' "$combined"
else
  printf '%b\n%b\n' "$line1" "$line2"
fi
