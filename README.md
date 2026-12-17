# BroadC4ster

YouTube / Twitch / Kick へ**同時配信**できる macOS 用配信アプリ（Rust / egui）。

## インストール（Homebrew）
```sh
brew install kustomape/tap/broadc4ster
broadc4ster
```
ffmpeg も依存として自動で入ります。ターミナルから起動するため、カメラ・マイク・**画面収録**の許可はターミナルアプリに対して求められます（画面収録を許可したらターミナルを再起動）。

## 機能
- **マルチ配信**: 1回のエンコード（VideoToolbox H.264 + AAC）で YouTube・Twitch・Kick に同時送信。1つが落ちても他は継続。ローカル録画（.mkv）も同時に可能
- **カメラ円抜き（ワイプ）**: 円 / 角丸 / 四角 / 枠なし、サイズ・位置・ズーム・切り抜き位置・ミラー・枠線（太さ/色）・影。プレビュー上でドラッグして移動
- **人物の背景透過（背景除去）**: Vision の人物セグメンテーションでカメラの背景を透過。透過した部分に好きな画像を挿入するか、透明のまま画面に重ねられます。形を「枠なし」にすると人物だけが浮かび、枠線と影は人物の輪郭に沿います。精度（速度優先 / 標準 / 高精度）と境界のぼかしを調整可能
- **コメント表示**: 3プラットフォームのチャットを1つのパネルに統合（YouTube は streamList でほぼリアルタイム、使えない場合はポーリングに自動切り替え）。配信画面へのオーバーレイ（位置・幅・文字サイズ・背景の濃さ・表示時間・最大数）
- **スポットライト**: コメントをダブルクリックすると、配信画面の上部に大きく表示
- **背景**: 画面キャプチャ（ScreenCaptureKit、自アプリは自動で除外）/ カメラ全画面 / 画像 / 単色
- **音声**: マイク + システム音声（PC音）のミックス、レベルメーター
- **音声エフェクト**: マイクにローカット・ノイズゲート・コンプレッサー・リミッター、ボイスチェンジャー（ピッチ・ロボット・無線）、エコー・リバーブ。プリセットとヘッドホンモニター付き
- **BGM**: プレイリスト（ファイル/フォルダの追加、ドラッグ&ドロップ、並べ替え）、ギャップレス再生、全曲/1曲リピート・シャッフル、シーク。配信に乗せる音量と自分に聞こえる音量を別々に調整。話している間は自動で BGM を下げるダッキング、配信の開始・停止に連動した再生
- 出力: 720p / 1080p / 1440p / 縦型 1080×1920、30/60fps

## ソースからビルド
必要なもの: macOS 14 以降、Rust（`brew install rust`）、Xcode または Command Line Tools、`brew install ffmpeg`
```sh
cargo build --release
./target/release/broadc4ster
cargo test                      # 単体テスト
cargo test -- --ignored         # ffmpeg で実エンコード・BGM デコード、Vision、描画の確認（BROADC4STER_PNG=out.png で画像出力）
```
設定は `~/Library/Application Support/BroadC4ster/config.json`、ストリームキーと API キーはキーチェーン（Swift 版と同じ項目なので引き継がれます）。

### 構成
| 部分 | 実装 |
|---|---|
| UI | eframe / egui |
| 画面・システム音声 | ScreenCaptureKit（`screencapturekit` クレート） |
| カメラ | ffmpeg の avfoundation 入力（RGBA で読み込み）。背景除去は Vision（`objc2-vision`）の人物セグメンテーション |
| マイク・モニター | cpal（Core Audio）。音声エフェクトは自前の DSP（ローカット / ゲート / コンプ / ピッチ / ロボット / 無線 / エコー / リバーブ / リミッター） |
| BGM | symphonia でデコード（mp3 / m4a / wav / flac / aiff / ogg）、48 kHz に変換してミキサーとローカル再生へ |
| 合成・コメント描画 | tiny-skia + cosmic-text（CPU） |
| エンコード・配信 | ffmpeg 1プロセス（映像は stdin、音声は名前付きパイプ、tee で全配信先へ） |
| チャット | tokio + tokio-tungstenite（Twitch IRC / Kick Pusher）、reqwest（YouTube Data API） |

### Homebrew のリリース手順
1. `Cargo.toml` と `packaging/macos/Info.plist` のバージョンを上げ、`git tag vX.Y.Z && git push --tags`
2. `curl -L https://github.com/KustomApe/broadC4ster/archive/refs/tags/vX.Y.Z.tar.gz | shasum -a 256`
3. `packaging/homebrew/broadc4ster.rb` の `url` と `sha256` を更新し、tap リポジトリ `KustomApe/homebrew-tap` の `Formula/broadc4ster.rb` にコピー

`brew install --HEAD kustomape/tap/broadc4ster` で master から直接ビルドもできます。

## 設定（⌘,）
| タブ | 内容 |
|---|---|
| 配信先 | 各サービスのサーバーURLとストリームキー（キーチェーンに保存）。キーは入力した時点で形式をチェックし（URL や空白、短すぎる値は配信を止め、各サービスの通常の形と違えば警告）、「表示」で中身を確認できます。配信先がキーを拒否したり接続できなかったりした場合は、どのサービスで何が起きたかを表示します。Kick は自分のダッシュボードにある Stream URL を貼り付けてください |
| チャット | YouTube: Data API v3 のAPIキー + 配信URL、取得方法（自動 / streamList / ポーリング）、本日の使用量 / Twitch: チャンネル名（ログイン不要）/ Kick: チャンネル名 |
| 映像 | 解像度、fps、エンコーダ、ビットレート |
| 詳細 | ffmpeg のパス、ffmpeg のログ（キーは伏せ字） |

ショートカット: ⇧⌘L 配信開始/停止、⇧⌘T テストコメント、⌘, 設定、⌥Space BGM 再生/一時停止（BGM タブ表示中）

## 注意
- YouTube のチャット取得は API の割り当て（1日 10,000 ユニット、太平洋時間 0 時にリセット）を使います。streamList なら約5.5時間、ポーリング（5秒間隔）なら約2.8時間分です。最小間隔を長くすると長時間の配信でも足ります
- Kick のチャットは非公式の Pusher WebSocket を使っています。Kick がキーを変えると切れることがあるため、その場合は 設定 → チャット → Pusher 接続設定 でキーを更新してください
