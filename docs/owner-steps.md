# Steps only the owner can take

Things that need the owner's accounts, certificates or money. The code around each one is
built and works without it; the step below turns it on.

## Desktop app: signing and installers

The unsigned pieces are in `desktop/packaging/` and build on any machine
(`desktop/packaging/README.md`). These steps make downloads that the systems trust.

### macOS: Developer ID and notarization

1. Join the Apple Developer Program (paid, yearly) with the organization that will publish.
2. In Xcode or on developer.apple.com, create a **Developer ID Application** certificate and
   install it in the login keychain of the machine that builds releases (or in CI as a
   base64 `.p12` with its password, imported into a temporary keychain).
3. Make an app-specific password, or better an App Store Connect API key, and store it for
   `notarytool`:
   `xcrun notarytool store-credentials agent-sync --apple-id … --team-id … --password …`
4. Build and sign:
   `cargo desktop-release && AGENT_SYNC_SIGN_IDENTITY="Developer ID Application: … (TEAMID)" AGENT_SYNC_NOTARY_PROFILE=agent-sync desktop/packaging/macos/build.sh`
   The script signs with the hardened runtime and `entitlements.plist`, makes the `.dmg`,
   notarizes it and staples the ticket.
5. Pick the bundle id for good (`org.agent-sync.desktop` is a placeholder in `Info.plist`) once
   the product's domain is decided. Changing it later loses notification permission and the
   login item.
6. Start at login on macOS uses `SMAppService`, which only works from the signed bundle; it is
   off until then (docs/open-questions.md, D7).

### Windows: Authenticode

1. Buy an OV code signing certificate. Since 2023 the private key must live in hardware: a
   cloud HSM (DigiCert KeyLocker, SSL.com eSigner) or Azure Trusted Signing (cheapest for a
   small publisher; needs an Azure account and identity checks).
2. Sign `agent-sync-desktop.exe`, build the MSI with WiX 4
   (`desktop/packaging/windows/agent-sync.wxs`), then sign the `.msi`, both with a timestamp
   server (`signtool sign /fd sha256 /tr <timestamp-url> /td sha256 …`, or the vendor's tool).
3. Fix the MSI's `UpgradeCode` before the first release and never change it after.
4. SmartScreen warns about new downloads until the certificate gains reputation; nothing to do
   but publish signed builds.

### Linux

1. Nothing to sign for the tarball (`desktop/packaging/linux/tarball.sh`): the app's updater
   checks our own signature (below).
2. When a `.deb` repository exists: make a GPG key for it, keep it offline, and sign the
   repository's `Release` file with it. Publish the public key on the product's domain.

### The updater's signing key (all systems)

The updater reads a signed list of versions from the product's domain, downloads, checks the
signature, then hands over to the system's installer (desktop/experience.md, 6.1). Its
network part is not built yet (docs/open-questions.md, D8). Before it ships:

1. Make an ed25519 key pair on an offline machine (for example `minisign -G` or
   `openssl genpkey -algorithm ed25519`).
2. Put the **public** key in the app's source (a constant in `desktop/app`); keep the private
   key out of the repository and out of CI logs, in a password manager or a hardware token.
3. Sign each release's version list with it.
4. Decide the product's domain; the updater's address and the bundle ids wait for it.
