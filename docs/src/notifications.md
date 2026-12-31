# Notifications

Singularr sends its notifications to a phone, a tablet or a computer itself. No other service is needed. [Other channels](#other-channels) work beside it, and each one has [its own rules](#what-a-channel-is-told-and-when).

## Turn a device on

1. Open Singularr on the device, at an `https` address.
2. On an iPhone or iPad, tap **Share**, then **Add to Home Screen**, and open Singularr from there. Apple gives notifications to installed apps only. On other devices installing is optional: the browser offers it, and the page shows **Install app** when it does.
3. Open **Settings → Notifications** and choose **Turn on** under **Notifications on this device**. Allow notifications when the browser asks.
4. Choose **Test**.

Turn on each device by itself. It appears under **Channels** with the name of its browser. Open it there to rename it, to choose its events, or to have it hear about movies or shows alone.

A new device hears of what waits for you or broke: new and failed requests, downloads that need attention, processing that failed or is stuck, integrations that are offline, and actions that failed.

## Other channels

Open **Settings → Notifications** and choose **Add channel**. **Test** sends one message before you save.

| Channel | What it needs |
| --- | --- |
| Slack, Discord | The address of an incoming webhook |
| Microsoft Teams | The address of a workflow that starts when a webhook request arrives and posts the card it gets |
| Matrix | The homeserver, the room's ID and the access token of an account in the room. Encrypted rooms show the message unencrypted. |
| Email | A mail server |
| ntfy, Gotify | The server, and a topic or an application token |
| Telegram | A bot's token and the chat |
| Pushover, Pushbullet | A token. Pushbullet sends to every device of the account, or to one channel by its tag. |
| Apprise | The address of an Apprise server of your own, for any other service it knows, such as Signal or Home Assistant |
| Webhook | Any address that takes JSON |

## What a channel is told, and when

Open a channel, or a device, under **Channels**.

- **Events**: the ones it is told about, for movies, shows or both.
- **Libraries**: untick those it should not hear of. An event about no library, such as a request, still arrives.
- **Requests from**: the people whose requests it hears of. Everything else still arrives.
- **At once**: each event is a message of its own.
- **Quiet hours**: what happens between the two times arrives as one message at the end.
- **Once a day**: everything since the last message arrives as one.

**Send problems at once** lets what broke through at any time, such as a failed download or an integration that is offline. The times are those of the time zone under **Settings → General**. When you change the rules, what is waiting follows the new ones.

## The people who request

Under **People who request** you decide what the people who use Singularr Requests are told, by email and on their devices, and how the email looks. The steps are in [the guide to household requests](https://github.com/silenthooligan/singularr/blob/main/docs/household-requests.md#get-email).

On Singularr Requests each person turns on their own devices under **My requests → Updates and notifications**, and hears of their own requests alone. The steps are in [the guide to household requests](https://github.com/silenthooligan/singularr/blob/main/docs/household-requests.md#get-notices-on-a-phone-or-computer).

## Turn a device off

Choose **Turn off** on the device, or open it under **Channels** and choose **Delete channel**. When notifications are turned off in the browser instead, Singularr removes the device after its next message. The journal says so.

## What leaves the installation

A notification travels through the push service of the browser's maker: Google, Mozilla, Apple or Microsoft. It is encrypted for the one device, so the service cannot read it. The service sees the address of your installation, the time and the size. Singularr sends to these services only.

The installation signs its messages with a key of its own. The key is made once, stored sealed, and part of the backup. After a restore your own devices work as before. Those of the people who request are turned off, and each person turns them on again.

## When nothing arrives

| What you see | What to do |
| --- | --- |
| **Notifications need an https address** | Open Singularr at its `https` address. Browsers allow notifications nowhere else, except on the machine itself. |
| **Blocked** | Allow notifications for the site in the browser's settings, then reload the page. |
| The test is sent and nothing shows | Check the system's own settings: focus or do not disturb, and whether the browser may show notifications. |
| **Failed** beside the device | Open it under **Channels**. Its deliveries show the push service's answer. |

A device that is switched off gets its messages when it is back, for up to a day.
