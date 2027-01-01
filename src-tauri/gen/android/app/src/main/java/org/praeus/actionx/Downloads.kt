package org.praeus.actionx

import android.Manifest
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import androidx.annotation.RequiresApi
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin

// The Rust side downloads the models (see downloads.rs). This only keeps Android from
// stopping it while the app is not on screen, and shows how far it is.

/** What downloads.rs tells. The methods are implemented there. */
object Downloads {
  const val CHANNEL = "downloads"
  const val ID = 1

  /** Whether Rust runs in this process. It does not if Android started the process anew. */
  @Volatile var running = false

  /** From 0 to 1000, or less than 0 if nothing is being downloaded. */
  external fun progress(): Int

  fun notification(context: Context, progress: Int): Notification {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val channel = NotificationChannel(
        CHANNEL, context.getString(R.string.downloads), NotificationManager.IMPORTANCE_LOW
      )
      manager(context).createNotificationChannel(channel)
    }
    val open = PendingIntent.getActivity(
      context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE
    )
    return NotificationCompat.Builder(context, CHANNEL)
      .setSmallIcon(android.R.drawable.stat_sys_download)
      .setContentTitle(context.getString(R.string.downloading_models))
      .setContentText("${progress.coerceAtLeast(0) / 10} %")
      .setProgress(1000, progress.coerceAtLeast(0), false)
      .setContentIntent(open)
      .setOngoing(true)
      .setOnlyAlertOnce(true)
      .build()
  }

  fun manager(context: Context) =
    context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
}

/** Calls `show` with the progress every second until nothing is being downloaded, and then `done`. */
class Watcher(private val show: (Int) -> Unit, private val done: () -> Unit) : Runnable {
  private val handler = Handler(Looper.getMainLooper())

  override fun run() {
    val progress = if (Downloads.running) Downloads.progress() else -1
    if (progress < 0) return done()
    show(progress)
    handler.postDelayed(this, 1000)
  }

  fun stop() = handler.removeCallbacks(this)
}

@TauriPlugin
class DownloadsPlugin(private val activity: Activity) : Plugin(activity) {
  /** Call while the app is on screen, when a download has begun. */
  @Command
  fun keepAlive(invoke: Invoke) {
    Downloads.running = true
    activity.runOnUiThread {
      try {
        askToNotify()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
          DownloadJob.schedule(activity)
        } else {
          ContextCompat.startForegroundService(
            activity, Intent(activity, DownloadService::class.java)
          )
        }
        invoke.resolve()
      } catch (e: Exception) {
        // The download goes on as long as the app is on screen.
        invoke.reject(e.message ?: e.toString())
      }
    }
  }

  /** Without this permission there is only no notification. */
  private fun askToNotify() {
    val permission = Manifest.permission.POST_NOTIFICATIONS
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
      ContextCompat.checkSelfPermission(activity, permission) != PackageManager.PERMISSION_GRANTED
    ) {
      ActivityCompat.requestPermissions(activity, arrayOf(permission), 0)
    }
  }
}

/** A "user-initiated data transfer", which Android lets run for long. */
@RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
class DownloadJob : JobService() {
  private var watcher: Watcher? = null

  override fun onStartJob(params: JobParameters): Boolean {
    val show = { progress: Int ->
      setNotification(
        params, Downloads.ID, Downloads.notification(this, progress),
        JOB_END_NOTIFICATION_POLICY_REMOVE
      )
    }
    // At once: Android wants a notification soon after the start.
    show(0)
    watcher = Watcher(show) { jobFinished(params, false) }.also { it.run() }
    return true
  }

  // Such as for lack of a connection. Rust tries again by itself, and goes on once
  // Android starts this again.
  override fun onStopJob(params: JobParameters): Boolean {
    watcher?.stop()
    return true
  }

  companion object {
    fun schedule(context: Context) {
      val network = NetworkRequest.Builder()
        .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        .addCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
        .build()
      val job = JobInfo.Builder(Downloads.ID, ComponentName(context, DownloadJob::class.java))
        .setUserInitiated(true)
        .setRequiredNetwork(network)
        .setEstimatedNetworkBytes(1_500_000_000, 0)
        .build()
      val scheduler = context.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler
      check(scheduler.schedule(job) == JobScheduler.RESULT_SUCCESS) { "Android refused the job" }
    }
  }
}

/** The same for Android before 14. */
class DownloadService : Service() {
  private var watcher: Watcher? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    startForeground(Downloads.ID, Downloads.notification(this, 0))
    watcher?.stop()
    val show = { progress: Int ->
      Downloads.manager(this).notify(Downloads.ID, Downloads.notification(this, progress))
    }
    watcher = Watcher(show) { stopSelf() }.also { it.run() }
    return START_NOT_STICKY
  }

  override fun onDestroy() {
    watcher?.stop()
    super.onDestroy()
  }
}
