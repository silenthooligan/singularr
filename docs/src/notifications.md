# Get notifications on your devices

Singularr sends its notifications to a phone, a tablet or a computer itself. No other service is needed. The other channels (Slack, Discord, email, a webhook, ntfy, Telegram, Pushover and Gotify) work beside it.

## Turn a device on

1. Open Singularr on the device, at an `https` address.
2. On an iPhone or iPad, tap **Share**, then **Add to Home Screen**, and open Singularr from there. Apple gives notifications to installed apps only. On other devices installing is optional: the browser offers it, and the page shows **Install app** when it does.
3. Open **Settings → Notifications** and choose **Turn on** under **Notifications on this device**. Allow notifications when the browser asks.
4. Choose **Test**.

Turn on each device by itself. It appears under **Channels** with the name of its browser. Open it there to rename it, to choose its events, or to have it hear about movies or shows alone.

A new device hears of what waits for you or broke: new and failed requests, downloads that need attention, processing that failed or is stuck, integrations that are offline, and actions that failed.

## Turn a device off

Choose **Turn off** on the device, or open it under **Channels** and choose **Delete channel**. When notifications are turned off in the browser instead, Singularr removes the device after its next message. The journal says so.

## What leaves the installation

A notification travels through the push service of the browser's maker: Google, Mozilla, Apple or Microsoft. It is encrypted for the one device, so the service cannot read it. The service sees the address of your installation, the time and the size. Singularr sends to these services only.

The installation signs its messages with a key of its own. The key is made when the first device is turned on, stored sealed, and part of the backup. After a restore the devices work as before.

## When nothing arrives

| What you see | What to do |
| --- | --- |
| **Notifications need an https address** | Open Singularr at its `https` address. Browsers allow notifications nowhere else, except on the machine itself. |
| **Blocked** | Allow notifications for the site in the browser's settings, then reload the page. |
| The test is sent and nothing shows | Check the system's own settings: focus or do not disturb, and whether the browser may show notifications. |
| **Failed** beside the device | Open it under **Channels**. Its deliveries show the push service's answer. |

A device that is switched off gets its messages when it is back, for up to a day.
