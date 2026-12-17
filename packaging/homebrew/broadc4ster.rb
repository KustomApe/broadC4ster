class Broadc4ster < Formula
  desc "Multistreaming studio for YouTube, Twitch and Kick (macOS)"
  homepage "https://github.com/KustomApe/broadC4ster"
  url "https://github.com/KustomApe/broadC4ster/archive/refs/tags/v0.2.0.tar.gz"
  sha256 "fc7ee22b7ad4f738cefd5ded329ac9e819da99302be37f274cc67b7c4e780f42"
  head "https://github.com/KustomApe/broadC4ster.git", branch: "master"

  depends_on "rust" => :build
  depends_on "ffmpeg"
  depends_on macos: :sonoma

  def install
    # The screencapturekit crates build a small Swift bridge with `swift build`.
    # SwiftPM's own sandbox cannot start inside Homebrew's build sandbox, so turn it off.
    wrapper = buildpath/"swift-wrapper"
    wrapper.mkpath
    (wrapper/"swift").write <<~SH
      #!/bin/bash
      if [ "$1" = "build" ]; then shift; exec /usr/bin/swift build --disable-sandbox "$@"; fi
      exec /usr/bin/swift "$@"
    SH
    chmod 0755, wrapper/"swift"
    ENV.prepend_path "PATH", wrapper

    system "cargo", "install", *std_cargo_args
  end

  def caveats
    <<~EOS
      Start it from a terminal:
        broadc4ster

      macOS asks the terminal app for camera, microphone and screen-recording
      permission the first time. After allowing screen recording, restart the terminal.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/broadc4ster --version")
  end
end
