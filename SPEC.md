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
- **エージェントごとに1つのトレイアイコン**（Codex / Claude Code / Antigravity）。
- **一切使っていない枠（残り100%）は、アイコン・拡張インジケーター・詳細ウィンドウ・メニューのどこにも出さない。**
- **エージェントごとの表示モード**（`auto` / `always` / `hidden`、設定ファイルまたはメニューで変更可能）：
  - `auto`（既定）：使用中の枠が1つもないエージェントはアイコン自体を隠し、使い始めると自動で表示する（取得エラー時は気付けるよう表示する）。未インストールのエージェント（CLI が見つからない、`~/.claude` が無い）はエラー扱いせず非表示にし、30分ごとに再確認する。
  - `always`：初回取得が完了すれば、使用中の枠が無くても未インストールでもアイコンを表示する。
  - `hidden`：アイコンを表示せず、取得スレッドも停止する（`hidden` 以外に戻すと即座に取得を再開する）。
- 「隠す」はどの OS でもトレイから消すこと。Windows は NIM_DELETE（アイコンごとのタスクバー設定を保つためオブジェクトは残す）、Linux は StatusNotifierItem を破棄して D-Bus から登録解除する（Passive 状態は KDE などで「非表示の項目」に残るため使わない）。
- **フォールバック（「最低1つ残す」）**：`hidden` 以外のすべてのエージェントの初回取得が終わった時点で表示アイコンが0個なら、メニュー（更新・設定・自動起動・終了）に到達できるようアイコンを1つ残す。選択順は、① `hidden` 以外でインストール済みの最初のエージェント → ② `hidden` 以外の最初のエージェント → ③ 全員 `hidden` なら先頭のエージェント（Codex）。全員 `hidden` のフォールバック表示では、メニューと拡張インジケーター／詳細ウィンドウに「すべてのエージェントが非表示の設定です」と表示し、取得は再開しない。
- **アイコンはインジケーター（ゲージ）のみ。数字は描かない。**
  - 32×32（4×4 スーパーサンプリング）で描画する（Windows が 16px 等へ縮小する）。
  - **表示スタイル**（`rings` / `split`、設定ファイルまたはメニューで変更可能）：
    - `rings`（二重リング・既定）：中心にエージェント色の丸、その周りにリング。**外側リング＝5時間枠、内側リング＝週間枠**の残量。12時の位置から時計回りに、残り%の長さだけ弧を描く。枠の種類が1つだけのとき（例：週間枠のみ、Codex free の30日枠）は太いリング1本。使用中の枠が無い時は満タン（100%）、未取得なら溝のみ。
    - `split`（上下半円）：中心の丸の周りに1本のリングを置き、中央に水平の隙間を空けて**上半円＝5時間枠、下半円＝週間枠**とする。上下とも9時→3時へ左から右に残り%の長さだけ弧を描く。片方の枠しか無い時は無い側を溝のみで描く。`Other` 種別のみ（例：Codex free の30日枠）の時は全周リングにフォールバックする。使用中の枠が無い時は上下とも満タン（100%）、未取得なら上下とも溝のみ。
  - **色と閾値**（すべて設定ファイルで変更可能）：
    - 既定のゲージ色：残り > 50% 緑（`#34C759`）/ 20–50% 黄（`#FFCC00`）/ < 20% 赤（`#FF3B30`）/ 取得失敗・未ログイン 灰（`#969696`）。
    - 溝の色（`colors.track`）：未指定ならアイコンは半透明グレー（`rgba(128, 128, 128, 90)`）、拡張インジケーター・詳細ウィンドウはテーマ追従。
    - 中心の丸の色（`colors.agents.*`）：エージェント識別用。既定は Codex＝白系（`#EBEBEB`）、Claude＝オレンジ（`#D97757`）、Antigravity＝青（`#4285F4`）。明るい背景でも見えるよう暗い縁取りを付ける。
- **クレジット表示**（拡張インジケーター・詳細ウィンドウ・右クリックメニュー、および Linux のツールチップに表示）：
  - **Codex**（`account/rateLimits/read`）：
    - `result.rateLimits.credits`：`unlimited == true` なら「クレジット：無制限」、それ以外で `hasCredits == true` かつ空でない文字列または数値の `balance` があれば「クレジット：`<balance>`」。
    - `result.rateLimitResetCredits.availableCount`：1以上の整数 `n` があれば「無料リセット：`×<n>`」。
  - **Claude Code**（`GET /api/oauth/usage`）：
    - `extra_usage`：`is_enabled == true` かつ `used_credits` が有限数値のときに「追加使用量」を表示する。`decimal_places`（0〜6 にクランプ）があれば `10^decimal_places` で割って小数点以下 `decimal_places` 桁に整形し、無ければ整数または小数点以下2桁に整形する。`monthly_limit` があれば `<used> / <limit>`、空でない `currency` があれば通貨コード、有限の `utilization` があれば `（<切り捨て整数>%）` を付ける。
  - **Antigravity**：取得できる情報が無いため非表示。
  - クレジット関連のフィールドが欠損・null・型違いなどパースに失敗しても、枠（レート制限）本体のパースと表示は止めず、クレジット項目のみ無視する。
- **拡張インジケーター（Windows）／詳細ウィンドウ（Linux）**（ネイティブのツールチップの代わり）：
  - **Windows ホバー**：カーソルがアイコン上にある間、アイコンの上にポップアップ表示（フォーカスを奪わない）。
  - **Windows 左クリック**：固定表示。外側クリック / Esc / 同じアイコンの再クリックで閉じる。
  - **Linux**：アイコンの左クリック、またはメニューの「詳細を表示」で GTK ウィンドウを開く（Esc / × / 外側クリック / 再クリックで閉じる）。
  - 内容：エージェント色の丸＋名前（プラン）、枠ごとに円形ゲージ（中に残り%）・枠名・「リセット 12/09 11:59（あと6日14h）」または使い切り時の回復時刻、クレジット行、最下部に更新時刻 or エラー。
  - Windows 11 風（角丸・影）、タスクバーのライト/ダーク設定に追従、モニタごとの DPI に対応。表示中にデータや設定が更新されたら即時反映。
- **右クリックメニュー**：
  - タイトル（エージェント名・プラン）
  - （全員非表示フォールバック時：「すべてのエージェントが非表示の設定です」）
  - （設定ファイルに問題がある場合：`⚠ ...` を最大3件）
  - （Linux のみ：「詳細を表示」）
  - （取得エラー時：`⚠ ...`）
  - 枠ごとの詳細行（使い切り時の回復案内、各枠の残り%・リセット時刻、未使用時メッセージ）、クレジット行、更新時刻（いずれもクリック不可）
  - 区切り線
  - 今すぐ更新
  - 表示スタイル（サブメニュー：二重リング / 上下半円）
  - 表示するエージェント（サブメニュー：エージェントごとに 自動（使用中のみ） / 常に表示 / 表示しない）
  - （設定ファイル破損時：「（設定ファイルを修正するまで変更できません）」、読み取り専用時：「（home-manager で管理中）」、かつ上記2サブメニューは無効化）
  - 設定ファイルを開く
  - Windows 起動時に開始 / ログイン時に開始（ON/OFF。systemd 管理時は「自動起動: systemd で管理中」を表示）
  - 区切り線
  - バージョン表示（クリック不可）
  - 終了
- トースト通知は v1 では作らない。

## 4. 設定ファイル
- **場所**：
  - Windows：`%APPDATA%\agent-indicator\config.toml`
  - Linux：`$XDG_CONFIG_HOME/agent-indicator/config.toml`（未設定・空のときは `$HOME/.config/agent-indicator/config.toml`）
  - メニューの「設定ファイルを開く」は、ファイルが無ければコメント付きのひな形を生成してから、Windows は `ShellExecuteW`、Linux は `xdg-open` で開く。
- **キー**（すべて省略可能、省略時は既定値）：
  - `style`：`"rings"`（既定）| `"split"`
  - `agents.{codex, claude, antigravity}`：`"auto"`（既定）| `"always"` | `"hidden"`
  - `colors.{high, mid, low, error, track}`：`"#RRGGBB"` または `"#RRGGBBAA"`
  - `colors.agents.{codex, claude, antigravity}`：`"#RRGGBB"` または `"#RRGGBBAA"`（RGB のみ使用）
  - `thresholds.{mid, low}`：0〜100 の数値（既定 `mid = 50`、`low = 20`）
- **検証とフォールバック**：
  - 先頭の UTF-8 BOM は除去してパースする。未知のキーやテーブルは無視する。
  - 個別の値の型違い・不正な文字列・カラーコード不正は警告として記録し、その項目のみ既定値にフォールバックする（他の有効な項目は適用する）。警告はメニュー先頭に `⚠` で最大3件表示する。
  - `thresholds.mid` / `low` は 0〜100 にクランプし、`low > mid` の場合は `low = mid` に揃える。
  - TOML の構文エラー・非 UTF-8・ファイル読み込み失敗時はファイル全体を壊れた状態（`broken`）として既定値にフォールバックし、メニューからの変更（書き戻し）を無効化する。
- **再読み込み**：
  - 毎分のティックおよびメニューの「今すぐ更新」時に、ファイルの生バイト列（不在時は `None`）を前回読み込み時と比較し、変化があれば再読み込みしてアイコン・メニュー・拡張インジケーター／詳細ウィンドウ・ワーカーの停止/再開状態を更新する。
  - Nix store 内のファイルは mtime がエポック固定のため、mtime ではなく中身（バイト列）の比較で変化を検知する。
- **アトミックな書き戻し**：
  - メニューの「表示スタイル」「表示するエージェント」からの変更は、`toml_edit` でコメントや他の設定を保持したまま該当キーを更新する（ファイルが無ければひな形から作成）。
  - 同ディレクトリの `config.toml.tmp` に書き出してから `config.toml` へリネームするアトミック置換を行う（リネーム失敗時は一時ファイルを削除）。
- **読み取り専用時の扱い**：
  - `canonicalize` した実体パスが `/nix/store` で始まる場合（home-manager によるシンボリックリンク等）、またはファイルの `permissions().readonly()` が true の場合を読み取り専用と判定する。
  - 読み取り専用時はメニューの変更項目を無効化して「（home-manager で管理中）」を表示し、書き戻し処理でも書き込み前に読み取り専用を再確認して拒否する。

## 5. 更新タイミング
- 既定5分間隔。エージェントごとに別スレッドで取得し、1つが失敗しても他の表示には影響しない。
- 401/403 → 「要ログイン」表示にして30分間隔に落とす。429 → 15分待つ。その他の失敗 → 1, 2, 4… 最大30分のバックオフ。前回の値は残すが、表示は灰色にする。
- リセット時刻の30秒後に1回だけ前倒しで再取得する。
- 子プロセス（codex / agy）はウィンドウを出さず（CREATE_NO_WINDOW）、20秒でタイムアウトしたら kill する。

## 6. 技術構成
- **Rust**（stable-msvc）。主要クレート：`tray-icon`（トレイ＋メニュー。Linux は `ksni` バックエンド＝StatusNotifierItem を D-Bus で直接扱う）、`tao`（イベントループ）、`ureq`（HTTP）、`serde_json`、`toml_edit`、`chrono`。
- 単一 exe。`windows_subsystem = "windows"` でコンソールを出さない。二重起動は名前付き Mutex で防止。
- スタートアップ登録：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`。
- 構成：
  ```
  src/main.rs        イベントループ・トレイ管理・スケジューラ
  src/model.rs       Snapshot / Window / Status
  src/icon.rs        ゲージアイコン描画（RGBA）
  src/config.rs      設定ファイル・パレット
  src/providers/{codex,claude,antigravity}.rs
  ```

## 7. セキュリティ
- 認証情報は既存ファイルを読むだけで、保存・ログ出力・外部送信はしない。通信先は api.anthropic.com のみ（Codex / agy は公式 CLI 経由）。
- トークンを自前でリフレッシュしない（期限切れ時は「要ログイン」と表示）。

## 8. 非対象（v1）
トースト通知、設定画面（GUI。色などは設定ファイルで指定する）、履歴、他 OS。
