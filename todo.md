Investigate:
Will the ! issues accumulate a lot over time for a long term user? what other long term issues can we look into for jerc when it comes to the .cache over time? we want this to stay manageable and not retain unnecessary information over the course of months or years!

Issues to Fix:
- certain operations still show "mailbox change still running", again preventing closing of jerc, we should find out what these are and discuss whether we should have jerc cache this to be run on next start up, or allow jerc to close in the terminal, and the action continues in the background or something like that?

- Move to post quantum encryption because we love ai and government surveillance

- Sending an email seems to force the user to wait a long time. I'm guessing this is due to the fact we have a undo mechanism for sending mail! Perhaps we implement the noice toast plugin notification system first, then have that integrate with this issue!

Enhancements:
UI:
Should move towards some type of toast system where issues are shown as a toast than being cut off at the bottom, similar to a neovim's noice plugin! I think this would enhance UI.

Login hints for logins!
Check login first, automatically fill in email when possible, providing login hint!

compression algorithms for compressing the cache?

Properly register jerc to use it's own google app and microsoft domain keys with logo!

Protocol:
https for Gmail and Outlook using Gmail API and Graph API.
May need to look into this option, as could circumvent networks that intentionally block ports used in IMAP email, though this may be situational, a lot of people may not even run into this issue? (or will they? unsure.)

Also unsure if this is worth investing so much time into a whole new backend!
