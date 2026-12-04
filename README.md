# agent-indicator

AI コーディングエージェントの**レート制限の残り**（5時間枠・週間枠など）を、
タスクトレイに円形インジケーターで常時表示する常駐ツールです。Windows / Linux（Nix 対応）。

Shows the remaining rate limits (5-hour / weekly windows) of **Codex**, **Claude Code** and
**Antigravity** as circular gauges in the system tray. Windows and Linux (with a Nix flake).

| トレイアイコン | 拡張インジケーター（Windows） | 詳細ウィンドウ（Linux） |
|---|---|---|
| ![tray icons](docs/tray-icons.png) | ![flyout](docs/flyout.png) | ![linux popup](docs/flyout-linux.png) |

トレイアイコンは左から Claude（5時間枠 72%・週間枠 45%）、Codex（週間枠が残り少ない）、Antigravity（週間枠のみ）、取得エラー時。
上段がダーク、下段がライトのタスクバーです。

## 機能

- エージェントごとに1つのトレイアイコン。中心の丸の色でエージェントを区別します
  （Claude＝オレンジ、Antigravity＝青、Codex＝白）。
- アイコンの見た目を2種類から選べます。
  - **二重リング（既定）**：外側リング＝5時間枠、内側リング＝週間枠。12時から時計回りに残り%ぶん弧が伸びます。
  - **上下半円**：上が5時間枠、下が週間枠。どちらも左から右へ残り%ぶん弧が伸びます。
- 既定の色は残り 50% 超＝緑 / 20–50%＝黄 / 20% 未満＝赤 / 取得エラー＝灰です。
  ゲージの各色・エラー色・溝の色・中心の丸の色と、色が切り替わる閾値は設定ファイルでカラーコード指定できます。
- 表示するエージェントを「**自動（使用中のみ・既定）**／**常に表示**／**表示しない**」から選べます。
  - 「自動」では、一切使っていない枠（残り100%）は表示せず、使っている枠が無いエージェントはアイコンごと隠れます
    （Linux でもトレイから登録解除するので、KDE の「非表示の項目」などにも残りません）。
  - 「表示しない」にしたエージェントは、アイコンを出さずデータの取得も行いません。
- **Windows**：アイコンにカーソルを合わせると拡張インジケーター（枠ごとのゲージ・残り%・リセット時刻と残り時間・クレジット残量）を表示します。
  左クリックで固定表示します。
- **Linux**：アイコンの左クリック、またはメニューの「詳細を表示」で同じ内容の詳細ウィンドウを表示します（ライト/ダークテーマに追従）。
- 拡張インジケーター・詳細ウィンドウ・メニューにクレジット残量を表示します
  （Codex：クレジット残高／無制限、無料リセットの回数。Claude Code：追加使用量が有効なときの使用額／上限。Antigravity は取得できる情報が無いため非表示）。
- 右クリックメニュー：枠ごとの詳細・クレジット / 今すぐ更新 / 表示スタイル / 表示するエージェント / 設定ファイルを開く / Windows 起動時に開始（Linux はログイン時に開始） / 終了。
- 枠を使い切ると「使い切り・あと2h13mで回復（07:20）」のように回復までの時間を前面に表示します（1分ごとに更新）。
- 5分ごとに更新。リセット時刻の直後にも再取得します。スリープ復帰・エラー時のバックオフに対応しています。
- **Windows**：10分以上キーボード・マウス操作が無い間は30分ごとの更新に減らし、操作が戻るとすぐ取得し直します。

## データの取得方法

各ツールの**公式 CLI か、そのツール自身のログイン情報**を使います。取得のためにトークンを消費することはありません。

| エージェント | 方法 |
|---|---|
| Codex | `codex app-server`（JSON-RPC）の `account/rateLimits/read` |
| Claude Code | `~/.claude/.credentials.json` の OAuth トークンで `https://api.anthropic.com/api/oauth/usage` を取得 |
| Antigravity | `agy --output-format json -p /usage` |

- 認証情報は**読むだけ**で、保存・ログ出力・外部送信はしません。通信先は `api.anthropic.com` のみです。
- 既定（「自動」）では、インストールしていないエージェント（`codex` / `agy` コマンドや `~/.claude` が無いもの）は表示されません。
  Codex だけ、Claude Code だけ、といった使い方でもそのまま動きます。
  ログイン切れなどのエラーは灰色のアイコンで表示され、右クリックで内容を確認できます。
- 全エージェントが「未使用」「未インストール」「表示しない」でも、メニュー（更新・設定・終了）を開けるよう、アイコンは最低1つ残ります。
- `codex` / `agy` は `PATH` に加え、`~/.nix-profile/bin`・`/etc/profiles/per-user/$USER/bin`・`/run/current-system/sw/bin`・
  `~/.local/bin`・`~/.npm-global/bin` も探します（Windows では npm の `codex.cmd` も可）。
- Claude の使用量 API と `agy /usage` は**非公開・非公式**のインターフェースです。各ツールの更新で動かなくなる可能性があります。

> 本ツールは非公式のものであり、OpenAI・Anthropic・Google とは関係ありません。

## 設定

設定ファイルの場所：

- **Windows**：`%APPDATA%\agent-indicator\config.toml`
- **Linux**：`$XDG_CONFIG_HOME/agent-indicator/config.toml`（通常は `~/.config/agent-indicator/config.toml`）

右クリックメニューの「**設定ファイルを開く**」を選ぶと、ファイルが無ければコメント付きのひな形を作って既定のエディタで開きます。

全項目の例（既定値。すべての項目は省略可能です）：

```toml
style = "rings"

[agents]
codex = "auto"
claude = "auto"
antigravity = "auto"

[colors]
high = "#34C759"
mid = "#FFCC00"
low = "#FF3B30"
error = "#969696"
# track = "#80808060"   # 既定は未指定（アイコンは半透明グレー、拡張インジケーター・詳細ウィンドウはテーマに追従）

[colors.agents]
codex = "#EBEBEB"
claude = "#D97757"
antigravity = "#4285F4"

[thresholds]
mid = 50
low = 20
```

- `style`：アイコンの表示スタイル。`"rings"`（二重リング）または `"split"`（上下半円）。
- `agents.*`：各エージェントの表示モード。`"auto"`（自動：使用中のみ）、`"always"`（常に表示）、`"hidden"`（表示しない・取得も停止）。
- `colors.high` / `mid` / `low` / `error` / `track`：ゲージの色（残りが `mid` 超 / `low` 以上 `mid` 以下 / `low` 未満 / 取得エラー・未ログイン / 溝の色）。カラーコードは `#RRGGBB` か `#RRGGBBAA` で指定します。`track` を省略すると、アイコンでは半透明グレー、拡張インジケーター・詳細ウィンドウではテーマに追従します。
- `colors.agents.*`：中心の丸の色。カラーコードは `#RRGGBB` か `#RRGGBBAA` で指定します。
- `thresholds.mid` / `low`：ゲージの色が切り替わる閾値（0〜100）。`low` が `mid` を超える場合は `mid` に揃えられます。

反映と書き戻し：

- ファイルを保存すると、最大1分後（またはメニューの「今すぐ更新」）に自動で反映されます。
- 書式の誤りや不正な値があるとメニューの先頭に `⚠` で表示され、その項目は既定値になります。ファイル全体が壊れている間は、上書きを避けるためメニューからの変更（書き戻し）を止めます。
- メニューの「表示スタイル」「表示するエージェント」で変更した内容は、このファイルに書き戻されます（コメントは保持されます）。

## インストール

### Windows

PowerShell に次の1行を貼り付けて実行します（管理者権限は不要）。

```powershell
irm https://raw.githubusercontent.com/soponium/agent-indicator/main/install.ps1 | iex
```

- 最新版をダウンロードし、`SHA256SUMS.txt` でハッシュを検証してから
  `%LOCALAPPDATA%\Programs\agent-indicator\` に入れ、スタートメニューへの登録・ログイン時の自動起動・起動まで行います。
- **更新**：同じ1行をもう一度実行するだけです（動いているものは自動で終了して入れ替えます）。
- **アンインストール**：
  ```powershell
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/soponium/agent-indicator/main/install.ps1))) -Uninstall
  ```
- 自動起動を設定したくない場合は `-NoAutostart` を付けてください（付け方はアンインストールと同じ形式）。

### Windows（Scoop）

```powershell
scoop install https://github.com/soponium/agent-indicator/releases/latest/download/agent-indicator.json
```

### Windows（手動ダウンロード）

[Releases](https://github.com/soponium/agent-indicator/releases/latest) から
`agent-indicator-<バージョン>-windows-x64.exe` をダウンロードして実行するだけです（インストール不要の単体 exe）。

1. exe を好きな場所（例：`%LOCALAPPDATA%\Programs\agent-indicator\`）に置いて起動
2. 右クリックメニューの「Windows 起動時に開始」で自動起動を ON
3. やめるときは同メニューで自動起動を OFF にしてから「終了」し、exe を削除

> 署名していない exe のため、ブラウザでダウンロードした場合は初回起動時に Microsoft Defender SmartScreen の警告が出ることがあります。
> 「詳細情報」→「実行」で起動できます（上のかんたんインストールでは通常出ません）。
> 配布物は GitHub Actions がこのリポジトリのソースからビルドしたもので、`SHA256SUMS.txt` でハッシュを確認できます。

### Windows（ソースからビルド）

[Rust](https://rustup.rs/)（MSVC ツールチェーン）を入れてからビルドします。

```powershell
git clone https://github.com/soponium/agent-indicator
cd agent-indicator
cargo build --release
.\target\release\agent-indicator.exe
```

右クリックメニューの「Windows 起動時に開始」で自動起動を設定できます。
Windows 11 で新しいアイコンが `^` の中に隠れないよう、初回だけタスクバーに表示する設定を行います
（あとで隠した場合はその設定を尊重します）。

### Nix / NixOS

```sh
# その場で起動
nix run github:soponium/agent-indicator

# プロファイルに入れる
nix profile install github:soponium/agent-indicator
```

flake の入力として使う場合：

```nix
{
  inputs.agent-indicator.url = "github:soponium/agent-indicator";

  # NixOS / home-manager の設定内で
  environment.systemPackages = [ inputs.agent-indicator.packages.${pkgs.system}.default ];
  # または overlay: nixpkgs.overlays = [ inputs.agent-indicator.overlays.default ];
}
```

#### home-manager（ログイン時に自動起動）

systemd ユーザーサービスとして、グラフィカルセッションの開始時に起動します。

```nix
{
  inputs.agent-indicator.url = "github:soponium/agent-indicator";

  # home-manager の modules に追加
  imports = [ inputs.agent-indicator.homeManagerModules.default ];
  services.agent-indicator = {
    enable = true;
    # 省略可：設定ファイルも Nix で管理する場合に指定します
    settings = {
      style = "split";
      agents.antigravity = "hidden";
      colors.high = "#00C853";
      thresholds.low = 15;
    };
  };
}
```

- この方法で起動した場合、メニューの「ログイン時に開始」は表示されません（systemd 側で管理するため）。
- `settings` を指定すると `$XDG_CONFIG_HOME/agent-indicator/config.toml` が生成されます。この場合、ファイルは読み取り専用になり、メニューの設定変更項目は無効化されて「（home-manager で管理中）」と表示されます。
- `settings` を省略（既定の空 `{ }`）すればファイルは home-manager で管理されないため、メニューや手動編集から設定を変更できます。
- `home-manager switch` で設定を更新した際は、アプリが中身の変化を検知して最大1分以内に自動で再読み込みするため、サービスの再起動は不要です。

開発用シェル：`nix develop` → `cargo run`

### その他の Linux

[Releases](https://github.com/soponium/agent-indicator/releases/latest) の
`agent-indicator-<バージョン>-linux-x64.tar.gz`（x86_64、Ubuntu でビルド）も使えます。
実行には GTK3 が必要です（例：`sudo apt install libgtk-3-0`）。

ソースからビルドする場合は、GTK3 と D-Bus の開発パッケージが必要です。

```sh
# Debian / Ubuntu
sudo apt install build-essential pkg-config libgtk-3-dev libdbus-1-dev
cargo build --release
./target/release/agent-indicator
```

### Linux での注意

- トレイは StatusNotifierItem（D-Bus）を使います。**GNOME では
  [AppIndicator 拡張](https://extensions.gnome.org/extension/615/appindicator-support/) が必要**です
  （KDE Plasma・Xfce・waybar の tray などはそのままで表示されます）。
  i3bar・polybar など XEmbed にしか対応しないトレイでは、[snixembed](https://git.sr.ht/~steef/snixembed) などの
  変換ツールを併用してください。
- Linux のトレイはホバーを通知しないため、詳細ウィンドウ（枠ごとのゲージ・残り%・リセットまでの時間）は
  アイコンの**左クリック**（KDE Plasma・waybar・GNOME の拡張など）か、メニューの「**詳細を表示**」で開きます。
  もう一度クリック・Esc・×・ほかのウィンドウをクリックで閉じます。
  X11 ではマウスの位置に、Wayland ではコンポジタが決めた位置に開きます。
  要約はツールチップ（KDE Plasma・waybar など対応トレイのみ）にも表示されます。
- 「ログイン時に開始」は `~/.config/autostart/agent-indicator.desktop` を作成します。
  Nix でインストールした場合は、更新で変わらないプロファイル側のパス（`/etc/profiles/per-user/$USER/bin` など）を書き込みます。
  素の Hyprland など XDG autostart を実行しない環境では、`exec-once = agent-indicator` などで起動してください。
  home-manager を使っている場合は、上記の home-manager モジュールがおすすめです。

## デバッグ

```sh
agent-indicator --once   # 全エージェントを1回取得して標準出力に表示
```

Windows の配布版は GUI アプリのため、ファイルにリダイレクトすると確実です：
`agent-indicator.exe --once > once.txt`

取得に失敗したときは、`codex` / `agy` がエラー出力に出した最後の1行がエラーメッセージに付きます。

## 開発

- 仕様書：[SPEC.md](SPEC.md)
- テスト：`cargo test`

## License

[MIT](LICENSE)
