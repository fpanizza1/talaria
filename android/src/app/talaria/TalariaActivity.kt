package app.talaria

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import dev.rune.RuneActivity

/**
 * Rune's activity, plus what notifications need: the notification permission, this install's push
 * registration ([TalariaPush]), and opening what a tapped notification names (a chat, or a scheduled task's
 * latest run), and the installer's answers for an update. Nothing keeps running once the app leaves the screen: Hermes pushes instead.
 */
class TalariaActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        // Loads libtalaria.so (RuneView), so the native methods below exist afterwards.
        super.onCreate(savedInstanceState)
        TalariaNotify.ensureChannels(this)
        if (Build.VERSION.SDK_INT >= 33 && !TalariaNotify.canPost(this)) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQUEST_NOTIFICATIONS)
        }
        // This install's FCM token and key, registered with Hermes by the Rust side once connected.
        TalariaPush.nativeReady = true
        TalariaPush.start(this)
        // Installs an update the app downloaded (Sidebar › Update).
        TalariaUpdate.start(this)
        // Saves downloaded Hermes files into MediaStore.Downloads.
        TalariaFiles.start(this)
        openFrom(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        openFrom(intent)
    }

    override fun onResume() {
        super.onResume()
        TalariaNotify.foreground = true
        TalariaNotify.clearAll(this)
    }

    override fun onPause() {
        TalariaNotify.foreground = false
        super.onPause()
    }

    private fun openFrom(intent: Intent?) {
        intent ?: return
        if (intent.action == TalariaUpdate.ACTION_INSTALL_STATUS) {
            TalariaUpdate.onStatus(this, intent)
            intent.action = null
            return
        }
        intent.getStringExtra(TalariaNotify.EXTRA_CHAT)?.let { chat ->
            intent.removeExtra(TalariaNotify.EXTRA_CHAT)
            if (chat.isNotEmpty()) TalariaNotify.nativeOpenChat(chat)
        }
        intent.getStringExtra(TalariaNotify.EXTRA_CRON_JOB)?.let { job ->
            intent.removeExtra(TalariaNotify.EXTRA_CRON_JOB)
            if (job.isNotEmpty()) TalariaNotify.nativeOpenCron(job)
        }
    }

    private companion object {
        const val REQUEST_NOTIFICATIONS = 0x7A1
    }
}
