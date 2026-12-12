cask "redbull" do
  arch arm: "arm64", intel: "x86_64"

  version "0.3.0"
  sha256 arm:   "d2169abe52aa2b3e4c63200638c99d69fbbb9ab352298cd73e93ec01901ecfe0",
         intel: "d4d689ebf6a9a381dc276c341145b0bf40df7f2d11014f2fb0934f0b8aeb81d6"

  url "https://github.com/tsgates/redbull/releases/download/v#{version}/Redbull-#{version}-#{arch}.dmg"
  name "Redbull"
  desc "Menu-bar app that keeps your Mac awake"
  homepage "https://github.com/tsgates/redbull"

  app "Redbull.app"

  zap trash: [
    "~/Library/Application Support/Redbull",
    "~/Library/LaunchAgents/com.redbull.stayawake.login.plist",
    "~/Library/Preferences/com.redbull.stayawake.plist",
  ]
end
