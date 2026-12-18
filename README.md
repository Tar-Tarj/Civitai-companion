# Civitai Companion 2.0

A small Windows tray app for Civitai notifications, followers and Buzz. Check activity, open a comment in your browser or review transactions without keeping a Civitai tab open.

**Windows 10/11 x64** · **Rust + Slint** · **No WebView2 required**

[Download 2.0.0](https://github.com/Tar-Tarj/Civitai-companion/releases/tag/v2.0.0) · [All releases](https://github.com/Tar-Tarj/Civitai-companion/releases) · [Build from source](native/README.md)

| Portable EXE | Setup EXE | MSI |
| --- | --- | --- |
| [Run without installing](https://github.com/Tar-Tarj/Civitai-companion/releases/download/v2.0.0/Civitai-Companion-2.0.0-x64-Portable.exe) | [Install with the setup wizard](https://github.com/Tar-Tarj/Civitai-companion/releases/download/v2.0.0/Civitai-Companion-2.0.0-x64-Setup.exe) | [Use Windows Installer](https://github.com/Tar-Tarj/Civitai-companion/releases/download/v2.0.0/Civitai-Companion-2.0.0-x64.msi) |

Choose one package. All three contain the same app. The builds are unsigned, so Windows SmartScreen may display a warning. Check the download with `Get-FileHash` in PowerShell and compare it with [SHA256SUMS.txt](https://github.com/Tar-Tarj/Civitai-companion/releases/download/v2.0.0/SHA256SUMS.txt).

## A native interface with lower memory use

Version 2.0 replaces the Tauri/WebView2 interface with Slint's software renderer. Rust handles the UI, sync, audio and media in one process. Tauri's CLI is used only to package the Windows installers.

In a short offline comparison, **2.0 used about 95% less resident memory** with the window open.

| Interface | Processes | Median private working set |
| --- | ---: | ---: |
| 1.x WebView2, default settings | 7 | 124.43 MiB |
| 2.0.0 Slint | 1 | 6.11 MiB |

Both runs used 300 simulated notifications on the same Windows PC. We summed the private working sets of the app and its children between 5 and 20 seconds after launch. The 1.x figure comes from a development build with 13 samples. The 2.0.0 figure comes from 12 samples in `--demo` mode. These were separate runs with different sample feeds.

**With a live account**, an earlier 2.0 development build loaded 107 notifications, including 94 with media. Median usage was 12.53 MiB while scrolling and 12.84 MiB while browsing Buzz. The highest sample was 13.59 MiB over roughly three minutes. Memory use varies with display scaling, window size, media and activity.

## What's new

| Standard rows | Larger rows |
| :---: | :---: |
| <img src="docs/feed.png" width="350" alt="Demo feed at 100 percent with follower count, Buzz balances and notification filters"> | <img src="docs/zoom.png" width="350" alt="The same feed at 125 percent with larger icons, text and previews and an unchanged header"> |

- **Readable lists.** Choose 100% or 125% in **Settings → Behavior**. Only the icons, text and previews in notifications and Buzz transactions scale up. The app remembers your choice.
- **Quieter notifications.** Muted categories stay in the feed. New items in those categories appear read locally, without a sound, toast or unread badge. Muting does not change their status on Civitai.
- **Faster navigation.** Click a linked notification to open it in your default browser. Use **Mark all as read** for immediate action. Click or double-click the tray icon to restore the window.
- **Account and Buzz.** See total followers under your name and today's count beside it. Hover over Buzz for exact balances. Click to browse blue, yellow and green transactions for the current and previous month. Each tab remembers its scroll position.
- **Media and alerts.** Image previews and video stills load on demand. The cache shrinks after 45 seconds in the tray. Windows alerts group simultaneous events into one toast. Choose sounds by category.
- **THANKS.** Review and confirm a public thank-you comment on an image tip. Customize the text in **Settings → Notifications & Sounds**.

## Connect your account

1. Open **Settings → Account & Security**. If you're upgrading, read the migration note below first.
2. Create a key in [Civitai account security](https://civitai.red/user/account/security). Select only the permissions you need.
3. Paste the key, choose **Save key** and check the permissions shown. Click your avatar or press **F5** to refresh.

| Permission | What it enables |
| --- | --- |
| `UserRead` | Account identity and profile |
| `NotificationsRead` | Notification history and unread counts |
| `NotificationsWrite` | Marking items as read, including after opening a linked notification |
| `BuzzRead` | Balances and transaction history |
| `MediaRead` | Notification thumbnails |
| `SocialWrite` | Optional public THANKS comments |

### Moving from 1.x or a native preview

Quit the previous client from the tray and disable its Windows startup option before switching. Running two clients can duplicate alerts. Version 2.0 installs separately from 1.x. To carry over preferences, export them in 1.x and import them under **Settings → Privacy & Data** in 2.0.

The app uses Windows Credential Manager. If a 1.x key is available, 2.0 can use it until you save a separate key. Removing the 2.0 key restores access through the 1.x key if present. Native preview users keep their existing data directory and credential. Even in portable mode, local settings and cached data live under `%LOCALAPPDATA%\com.civitaicompanion.nativepreview`. Window size and zoom are device preferences and stay out of preference exports.

## Shortcuts

| Input | Action |
| --- | --- |
| **Ctrl + Numpad +** / **Ctrl + Numpad −** | Select 125% / 100% list zoom |
| **Esc**, **Browser Back**, mouse Back or wheel tilt left | Return to the main feed |
| **F5** | Sync now |
| **Page Up**, **Page Down**, **Home**, **End** | Navigate the list |
| Right-click the tray icon | Show, sync or quit |

The optional release check reads GitHub release information at startup. Updates are installed manually. Civitai Companion is an independent desktop client.
