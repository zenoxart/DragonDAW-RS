# Windows: signing and the Microsoft Store

Unsigned programs from the internet get Windows' strongest SmartScreen warning ("Windows protected your
PC", unknown publisher). There are two ways to change that; both are prepared here and switch on when you
add their settings – nothing else has to change.

| | Microsoft Store (MSIX) | Code signing certificate |
|---|---|---|
| Warning | **none** – Store installs are trusted | milder: your name is shown; the warning fades as downloads build up reputation (EV certificates no longer skip this) |
| Cost | free for individual developers | about €70–400 a year, depending on the certificate |
| Updates | by the Store | the app's own updater |
| Who signs | Microsoft, after certification | you, with your certificate |

## 1. Microsoft Store (recommended)

1. Create a free individual developer account at <https://storedeveloper.microsoft.com> (Partner Center).
2. Reserve the name **Dragon DAW** (Apps and games › New product › MSIX or PWA app).
3. In the product, open **Product management › Product identity** and copy three values into the
   repository's variables (GitHub › Settings › Secrets and variables › Actions › **Variables**):
   - `MSIX_IDENTITY_NAME` – *Package/Identity/Name*
   - `MSIX_PUBLISHER` – *Package/Identity/Publisher* (starts with `CN=`)
   - `MSIX_PUBLISHER_DISPLAY_NAME` – *Package/Properties/PublisherDisplayName*
4. Every release build then makes `dragon-daw-<version>-windows-x86_64.msix` (workflow run › Artifacts ›
   **microsoft-store-msix**). Upload it in a new submission; fill in the store listing, age rating and
   privacy policy, and submit. The package declares *runFullTrust* (a desktop app: plugins, ASIO, your
   files) – say in the submission notes that it is a digital audio workstation that hosts audio plugins.

The package is left unsigned on purpose: the Store signs it. Inside the Store version the app doesn't
update itself (the Store does), double-clicking a `.dragon` project opens it, and `dragon` works in any
terminal.

Build one by hand: `./packaging/windows/make-msix.ps1 -AppDir <unpacked zip folder> -Version 2.1.0 -Out dragon-daw.msix`
(needs the Windows SDK).

## 2. Signing the downloads with a certificate

For the zip on GitHub. Certificates are tied to a verified person or company; since 2023 their keys live on
a USB token or in a cloud service, not in a file. Options for an individual in the EU:

- **Certum Open Source Code Signing** (cheapest, for open-source projects; "Open Source Developer <name>"):
  cloud (SimplySign) or card. Sign on your own PC with the script below.
- **SSL.com Individual Validation** with **eSigner** (cloud): works in the build pipeline – add the secrets
  `ES_USERNAME`, `ES_PASSWORD`, `ES_CREDENTIAL_ID`, `ES_TOTP_SECRET` (GitHub › Settings › Secrets › Actions).
- A certificate you have as a **.pfx** file: add `WINDOWS_SIGN_PFX` (the file, base64:
  `[Convert]::ToBase64String([IO.File]::ReadAllBytes("me.pfx"))`) and `WINDOWS_SIGN_PFX_PASSWORD`.
- **Azure Artifact Signing** (about $10 a month) is the simplest in pipelines, but takes individuals only in
  the USA and Canada (companies also in the EU and UK).

With the secrets set, the release workflow signs `dragon-daw.exe` and `dragon.exe`, checks the signatures and
fails the build if they are not valid.

On your own PC (token or SimplySign connected):

```powershell
./packaging/windows/sign.ps1 -Files dragon-daw.exe, dragon.exe -Thumbprint <certificate thumbprint>
```

(`certmgr.msc` › Personal › Certificates › your certificate › Details › Thumbprint.) Every signature is
timestamped, so it stays valid after the certificate expires.
