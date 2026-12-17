cask "broadc4ster" do
  version "@version@"
  sha256 "@sha256@"

  url "https://github.com/KustomApe/broadC4ster/releases/download/v#{version}/BroadC4ster-macos-arm64.zip"
  name "BroadC4ster"
  desc "Multistreaming studio for YouTube, Twitch and Kick"
  homepage "https://github.com/KustomApe/broadC4ster"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on formula: "ffmpeg"
  depends_on macos: :sonoma

  app "BroadC4ster.app"

  # The app is ad-hoc signed, not notarised: let Gatekeeper open it.
  postflight_steps do
    run "/usr/bin/xattr",
        args:           ["-dr", "com.apple.quarantine", "{{appdir}}/BroadC4ster.app"],
        writable_paths: ["BroadC4ster.app"],
        writable_base:  :appdir
  end

  uninstall quit: "com.broadc4ster.app"

  zap trash: [
    "~/Library/Application Support/BroadC4ster",
    "~/Library/Preferences/com.broadc4ster.app.plist",
    "~/Library/Saved Application State/com.broadc4ster.app.savedState",
  ]

  caveats <<~EOS
    初回起動時にカメラ・マイク・画面収録の許可を求められます。
    画面収録を許可したら BroadC4ster を一度終了して起動し直してください。
    アップデート後に画面やPCの音が取り込めなくなったら、
      システム設定 › プライバシーとセキュリティ › 画面収録とシステムオーディオ録音
    で BroadC4ster を一覧から削除して許可し直してください。
  EOS
end
