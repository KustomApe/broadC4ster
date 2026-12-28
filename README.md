<div align="center">
    <img src="./packaging/icon.png" alt="BroadC4ster icon" width="112" height="112">
    <h1>BroadC4ster</h1>
    <p><strong>YouTube・Twitch・Kick へ同時配信できる macOS 向けの配信スタジオ。Rust 製。</strong></p>
    <p>
        <a href="./docs/guide.md">使い方</a> ·
        <a href="https://github.com/KustomApe/broadC4ster/releases/latest">ダウンロード</a> ·
        <a href="./docs/development.md">開発</a> ·
        <a href="./docs/releasing.md">リリース</a>
    </p>
</div>

## できること

- **マルチ配信**: 1 回のエンコード (VideoToolbox H.264 + AAC) で YouTube・Twitch・Kick と任意の RTMP / SRT サーバーに同時送信。1 つが落ちてもほかは継続し、切れた配信先には自動で再接続。
- **録画**: 配信とは別に開始・停止でき、終わると MP4 に自動変換。配信と別の画質でも録画可能。
- **シーンとレイヤー**: 背景・カメラ・コメント・レイヤーの組み合わせを保存して ⌘1〜⌘9 で切り替え (フェード付き)。ロゴ画像・文字・時計・テロップを重ねてプレビュー上で配置。
- **アラート**: Super Chat・Bits・メンバー・ギフト・レイドをアニメーションと効果音で表示。
- **配信の状態**: ビットレート・fps・フレーム落ち・CPU のグラフと警告。
- **カメラのワイプ**: 円・角丸・四角・枠なし。サイズ、位置、ズーム、切り抜き位置、ミラー、枠線、影。プレビュー上でドラッグして移動。
- **人物の背景除去**: Vision の人物セグメンテーションでカメラの背景を透過。人物の後ろに好きな画像を入れるか、透明のまま重ねられます。「枠なし」では枠線と影が人物の輪郭に沿います。
- **コメント表示**: 3 サービスのチャットを 1 つのパネルにまとめて表示 (YouTube は streamList でほぼリアルタイム)。配信画面へのオーバーレイと、ダブルクリックで大きく出すスポットライト。
- **背景**: 画面キャプチャ (ScreenCaptureKit、自分のウィンドウは自動で除外。ウィンドウ単位・範囲指定も可)・カメラ全画面・画像・単色。
- **コメントの管理と投稿**: NG ワード・NG ユーザーのフィルター。ログインすればアプリからコメントを投稿。
- **音声**: マイクとシステム音声 (PC の音) のミックス。マイクにローカット・ノイズゲート・コンプレッサー・リミッター、ボイスチェンジャー、エコー・リバーブ。プリセットとヘッドホンモニター付き。
- **操作**: マイク・システム音声・BGM のワンクリックミュート、休憩モード、効果音ボタン (サウンドボード)、自由に変えられるショートカット (システム全体でも可)。
- **BGM**: プレイリスト、曲間の途切れない再生、リピート・シャッフル・シーク。配信に乗せる音量と自分に聞こえる音量を別々に調整。話している間は自動で音量を下げ、配信の開始・停止に合わせて再生。
- **ストリームキーの確認**: 入力した時点でキーの形式をチェック。配信先がキーを拒否したり接続できなかったりしたら、どのサービスで何が起きたかを表示。
- **出力**: 720p・1080p・1440p・縦型 1080×1920、30 / 60 fps。

## インストール

```sh
brew tap kustomape/tap
brew trust kustomape/tap
brew install --cask broadc4ster                    # ビルド済みの .app (ffmpeg も入ります)
brew install --formula kustomape/tap/broadc4ster   # またはソースからビルド (ターミナルから起動)
```

Homebrew 7 以降は公式以外の tap を `brew trust` で信頼するまで読み込みません。更新は `brew upgrade` です。

Cask は Apple silicon の Mac (macOS 14 Sonoma 以降) が必要です。[最新リリース](https://github.com/KustomApe/broadC4ster/releases/latest)の ZIP からも入れられます (ffmpeg は `brew install ffmpeg` で別に入れてください)。Formula から Cask に切り替えるときは、先に `brew uninstall --formula broadc4ster` を実行してください。設定とストリームキーはそのまま引き継がれます。

初回起動時にカメラ・マイク・画面収録の許可を求められます。画面収録を許可したらアプリを一度終了して起動し直してください。Formula で入れてターミナルから起動した場合は、許可はターミナルアプリに対して求められます。

> ビルド済みの .app はアドホック署名です。Cask はインストール時に quarantine 属性を外します。ZIP から入れて Gatekeeper に「開けません」と止められた場合は `xattr -dr com.apple.quarantine /Applications/BroadC4ster.app` を実行してください ([リリース](./docs/releasing.md))。

## ソースから

```sh
cargo run --release              # 実行 (ffmpeg が必要: brew install ffmpeg)
cargo test                       # テスト (-- --ignored で ffmpeg・Vision・BGM の実ファイルを使う確認)
scripts/bundle.sh                # build/BroadC4ster.app を作成
scripts/package.sh               # dist/ に ZIP と SHA-256
```

構成は [net4nalyzer](https://github.com/KustomApe/net4nalyzer) にならい、packaging/ に Info.plist・アイコン・Homebrew の Cask と Formula、scripts/ にビルド用のスクリプトを置いています。詳しくは [開発](./docs/development.md) を参照してください。
