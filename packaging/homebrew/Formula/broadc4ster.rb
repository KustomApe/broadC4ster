class Broadc4ster < Formula
  desc "Multistreaming studio for YouTube, Twitch and Kick (macOS)"
  homepage "https://github.com/KustomApe/broadC4ster"
  url "https://github.com/KustomApe/broadC4ster.git",
      tag:      "@tag@",
      revision: "@revision@"
  head "https://github.com/KustomApe/broadC4ster.git", branch: "master"

  depends_on "rust" => :build
  depends_on "ffmpeg"
  depends_on macos: :sonoma

  def install
    system "cargo", "install", *std_cargo_args
  end

  def caveats
    <<~EOS
      Start it from a terminal:
        broadc4ster

      macOS asks the terminal app for camera, microphone and screen-recording
      permission the first time. After allowing screen recording, restart the terminal.

      For the app with its own icon in /Applications, install the cask instead:
        brew uninstall --formula broadc4ster && brew install --cask broadc4ster
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/broadc4ster --version")
  end
end
