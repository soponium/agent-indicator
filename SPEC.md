# Agent Indicator 仕様書

## 1. 目的
Windows タスクバー右下（通知領域）に、Codex / Claude Code / Antigravity の
レート制限の**残り**（5時間枠・週間枠など）を、エージェントごとのインジケーターで常時表示する。

## 2. データ取得（すべて実機確認済み）

| エージェント | 方法 | 取得値 |
|---|---|---|
| Codex | `codex app-server`（stdio JSON-RPC）で `initialize` → `account/rateLimits/read` | `rateLimits.primary/secondary.{usedPercent, windowDurationMins, resetsAt(unix秒)}`、`planType` |
| Claude Code | `~/.claude/.credentials.json` の `claudeAiOauth.accessToken` で `GET https://api.anthropic.com/api/oauth/usage`（`anthropic-beta: oauth-2025-04-20`） | `five_hour` / `seven_day` / `seven_day_opus` / `seven_day_sonnet` の `{utilization(使用%), resets_at}`。null の枠は無視 |
| Antigravity | `agy --output-format json -p /usage`（トークン消費なし・約4秒、終了コードは 255） | `command.data.groups[].buckets[].{window("5h"/"weekly"), remaining_fraction, reset_time}`。グループ例：Gemini Models / Claude and GPT models |

- Antigravity で `reset_time` が 1970 の枠は「未使用（100%）」として扱う。
- 複数グループがある場合、アイコンには**同じ窓種のうち残りが最小の値**を使う。詳細は拡張インジケーターに出す。

## 3. 表示仕様
- **エージェントごとに1つのトレイアイコン**（Codex / Claude / Antigravity）。
- **一切使っていない枠（残り100%）は、アイコン・拡張インジケーター・メニューのどこにも出さない。** 使用中の枠が1つもないエージェントはアイコン自体を隠し、使い始めると自動で表示する（取得エラー時は気付けるよう表示する）。
- **未インストールのエージェント**（CLI が見つからない、`~/.claude` が無い）はエラー扱いせず非表示にし、30分ごとに再確認する。
- 「隠す」はどの OS でもトレイから消すこと。Windows は NIM_DELETE（アイコンごとのタスクバー設定を保つためオブジェクトは残す）、Linux は StatusNotifierItem を破棄して D-Bus から登録解除する（Passive 状態は KDE などで「非表示の項目」に残るため使わない）。
- 全エージェントの初回取得が終わった時点で表示アイコンが0個なら、インストール済みの最初のエージェント（無ければ Codex）のアイコンを1つ残し、メニュー（更新・自動起動・終了）に到達できるようにする。
- **アイコンはインジケーター（ゲージ）のみ。数字は描かない。**
  - 32×32 で描画（Windows が 16px 等へ縮小する）。
  - **円形ゲージ**：中心にエージェント色の丸、その周りにリング。**外側リング＝5時間枠、内側リング＝週間枠**の残量。12時の位置から時計回りに、残り%の長さだけ弧を描く。枠の種類が1つだけのとき（例：Codex free の30日枠）は太いリング1本。
  - バーの色：残り > 50% 緑 / 20–50% 黄 / < 20% 赤。取得失敗・未ログインは灰色の枠のみ。
  - 中心の丸の色でエージェントを見分ける（Codex＝白系、Claude＝オレンジ、Antigravity＝青）。
- **拡張インジケーター**（ネイティブのツールチップの代わり）：
  - **ホバー**：カーソルがアイコン上にある間、アイコンの上にポップアップ表示（フォーカスを奪わない）。
  - **左クリック**：固定表示。外側クリック / Esc / 同じアイコンの再クリックで閉じる。
  - 内容：エージェント色の丸＋名前（プラン）、枠ごとに円形ゲージ（中に残り%）・枠名・「リセット 12/09 11:59（あと6日14h）」、最下部に更新時刻 or エラー。
  - Windows 11 風（角丸・影）、タスクバーのライト/ダーク設定に追従、モニタごとの DPI に対応。表示中にデータが更新されたら即時反映。
- **右クリックメニュー**：枠ごとの詳細行（クリック不可）/ 今すぐ更新 / スタートアップに登録（ON/OFF）/ 終了。
- トースト通知は v1 では作らない。

## 4. 更新タイミング
- 既定5分間隔。エージェントごとに別スレッドで取得し、1つが失敗しても他の表示には影響しない。
- 401/403 → 「要ログイン」表示にして30分間隔に落とす。429 → 15分待つ。その他の失敗 → 1, 2, 4… 最大30分のバックオフ。前回の値は残すが、表示は灰色にする。
- リセット時刻の30秒後に1回だけ前倒しで再取得する。
- 子プロセス（codex / agy）はウィンドウを出さず（CREATE_NO_WINDOW）、20秒でタイムアウトしたら kill する。

## 5. 技術構成
- **Rust**（stable-msvc）。主要クレート：`tray-icon`（トレイ＋メニュー。Linux は `ksni` バックエンド＝StatusNotifierItem を D-Bus で直接扱う）、`tao`（イベントループ）、`ureq`（HTTP）、`serde_json`、`chrono`。
- 単一 exe。`windows_subsystem = "windows"` でコンソールを出さない。二重起動は名前付き Mutex で防止。
- スタートアップ登録：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`。
- 構成：
  ```
  src/main.rs        イベントループ・トレイ管理・スケジューラ
  src/model.rs       Snapshot / Window / Status
  src/icon.rs        ゲージアイコン描画（RGBA）
  src/providers/{codex,claude,antigravity}.rs
  ```

## 6. セキュリティ
- 認証情報は既存ファイルを読むだけで、保存・ログ出力・外部送信はしない。通信先は api.anthropic.com のみ（Codex / agy は公式 CLI 経由）。
- トークンを自前でリフレッシュしない（期限切れ時は「要ログイン」と表示）。

## 7. 非対象（v1）
トースト通知、設定 GUI、履歴、他 OS。
