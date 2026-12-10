package io.github.acnhrecomp;

import android.app.NotificationManager;
import android.app.job.JobParameters;
import android.app.job.JobService;

/**
 * Android 14+ (API 34+) user-initiated data transfer {@link JobService} wrapper for {@link GameDownload}.
 *
 * <p>Executes large multi-gigabyte Dropbox game-folder downloads without triggering Android 15's
 * {@code dataSync} foreground-service time limit and allows {@code JobScheduler} to reschedule
 * interrupted transfers automatically across network transitions.
 */
public class GameDownloadJob extends JobService {
    private volatile boolean stopped;

    @Override
    public boolean onStartJob(final JobParameters params) {
        stopped = false;
        GameDownload.ensureChannel(this);
        setNotification(
                params,
                GameDownload.NOTE,
                GameDownload.buildNote(this, "Starting the download", 0, 0),
                JOB_END_NOTIFICATION_POLICY_REMOVE);

        GameDownload.startWorker(this, new GameDownload.ProgressSink() {
            @Override
            public void onProgress(String text, long done, long total) {
                if (!stopped) {
                    setNotification(
                            params,
                            GameDownload.NOTE,
                            GameDownload.buildNote(GameDownloadJob.this, text, done, total),
                            JOB_END_NOTIFICATION_POLICY_REMOVE);
                }
            }

            @Override
            public void onFinish(String fail, boolean interrupted) {
                if (!stopped) {
                    // Stopped from outside (not an error a retry cannot fix): JobScheduler runs it again.
                    if (!interrupted) GameDownload.postDoneNotification(GameDownloadJob.this, fail);
                    jobFinished(params, interrupted);
                }
            }
        });
        return true;
    }

    // Android 14+ calls this on every network change while the job runs. The download's own retries already handle
    // a lost or changed network, so nothing to do: without the override JobService logs a warning each time.
    @Override
    public void onNetworkChanged(JobParameters params) {}

    @Override
    public boolean onStopJob(JobParameters params) {
        stopped = true;
        GameDownload.stopWorker();
        // Reschedule automatically when network / device constraints are satisfied again.
        return true;
    }
}
