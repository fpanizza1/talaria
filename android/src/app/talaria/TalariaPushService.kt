package app.talaria

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

/**
 * Hermes' pushes (hermes-plugin/talaria), through the Talaria relay: data messages sealed with this
 * install's key ([TalariaPush.open]) holding `kind`, `title`, `body` and `id`, plus `session` (reply,
 * prompt) or `job_id` (cron). Android starts this service for each one, even when Talaria isn't
 * running. Anything that doesn't open with the key is dropped.
 */
class TalariaPushService : FirebaseMessagingService() {
    override fun onMessageReceived(message: RemoteMessage) {
        val data = TalariaPush.open(this, message.data) ?: return
        val kind = data["kind"].orEmpty()
        val title = data["title"].orEmpty().ifEmpty { "Hermes" }
        val body = data["body"].orEmpty()
        val id = data["id"].orEmpty().ifEmpty { message.messageId ?: System.currentTimeMillis().toString() }
        val session = data["session"].orEmpty()
        when (kind) {
            // A chat's newest reply or open prompt replaces its previous notification. On screen,
            // the app shows it itself.
            "reply", "prompt" -> if (!TalariaNotify.foreground) {
                TalariaNotify.show(this, "chat-$session", title, body, chat = session)
            }
            "cron" -> TalariaNotify.show(this, "cron-$id", title, body, job = title)
            else -> TalariaNotify.show(this, "push-$id", title, body)
        }
    }

    override fun onNewToken(token: String) = TalariaPush.hand(this, token)
}
