class TuiTest < Formula
  desc "Control, inspect, test, and record terminal sessions"
  homepage "https://github.com/microsoft/tui-test"
  version "0.1.2"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/microsoft/tui-test/releases/download/0.1.2/tui-test-aarch64-apple-darwin.tar.gz"
      sha256 "0b73383a047d5947fc8280b696b0561fb90625d67d89bc2b89c70007f5af9b52"
    end

    on_intel do
      url "https://github.com/microsoft/tui-test/releases/download/0.1.2/tui-test-x86_64-apple-darwin.tar.gz"
      sha256 "8f8839b392dcd989a2c2aa31ea5ae4c8e62eddaf76176e608ebe21fc5f1ed77e"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/microsoft/tui-test/releases/download/0.1.2/tui-test-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "d2182d9a318829233241982de791a20e385782e5d0b80a56b856d42779967987"
    end

    on_intel do
      url "https://github.com/microsoft/tui-test/releases/download/0.1.2/tui-test-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "18fe66f24d8a3ac86c4d3590caba4c61a87dad02e9db673ae05014eb3f0dc128"
    end
  end

  def install
    bin.install "tui-test"
  end

  test do
    system bin/"tui-test", "--version"
  end
end
