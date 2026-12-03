// Ported to Java from iannitram/save-relay (MIT: third_party/save-relay/LICENSE), revision
// 1bb84b888f43c531afe3181b0888098979df71cb, bindings/android/src/main/kotlin/org/saverelay/SaveRelay.kt: the same class,
// methods and natives (third_party/save-relay/save_relay_jni.c), so the JNI names match. The app's APK is built with
// javac and d8 only (tools/build_android.sh), hence Java. One change: the natives are in the app's own library
// (lib<game>.so links save-relay's C interface through crates/runtime), so that is the one loaded.
package org.saverelay;

/**
 * save-relay for Android. Create one instance for the process and keep it (an application-level
 * singleton): the native library holds one host (credentials and network) at a time, and the
 * newest successfully initialised instance owns it.
 *
 * <p>Threading: every method may block on the network or the disk, so call all of them off the
 * main thread. The game-file methods are meant to be used from several threads at once: run
 * {@link #gameFilesDownload} on one background thread (a foreground service for gigabytes) and
 * call {@link #gameFilesProgress} and {@link #gameFilesCancel} from others; they return at once.
 * One download runs at a time per process.
 */
public final class SaveRelay implements AutoCloseable {
    static {
        System.loadLibrary("acnh");
    }

    /** The version of the game-file interface the native library speaks. */
    public static final int GAME_FILES_VERSION = 1;

    /** How often {@link #close()} repeats its cancel while a download returns. */
    private static final long CANCEL_REPEAT_MS = 200L;

    private static final Object REGISTRY = new Object();
    private static SaveRelay current;

    /**
     * The answer of the native init. The library and this wrapper's own bookkeeping change the
     * current host under one lock, so several instances created at once agree with the library
     * on which one is current.
     */
    public final String initialized;

    /**
     * Whether the library accepted this instance's host. A refused instance ({@code busy},
     * because a download was running) is not connected: its calls would use whichever host is
     * active, so create it again once the download has returned.
     */
    public final boolean isReady;

    private final Object lifecycle = new Object();
    private int activeDownloads;
    private boolean closeRequested;

    public SaveRelay(String home, String data, String config, String documents, SaveRelayHost host) {
        synchronized (REGISTRY) {
            initialized = take(nativeInit(home, data, config, documents, host));
            if (initialized.contains("\"ok\":true")) {
                current = this;
            }
        }
        isReady = initialized.contains("\"ok\":true");
    }

    public String pull(String manifestJson, String savesDir, String resolve) {
        return take(nativePull(manifestJson, savesDir, resolve));
    }

    public String push(String manifestJson, String savesDir, String resolve) {
        return take(nativePush(manifestJson, savesDir, resolve));
    }

    public String status(String manifestJson, String savesDir) {
        return take(nativeStatus(manifestJson, savesDir));
    }

    public String setup(String server, String user, String password, String device, String root) {
        return take(nativeSetup(server, user, password, device, root));
    }

    public String signInStart(String service, String redirectUri, String device, String root) {
        return take(nativeSignInStart(service, redirectUri, device, root));
    }

    public String signInFinish(String redirectUrl) {
        return take(nativeSignInFinish(redirectUrl));
    }

    /** The version of the game-file interface the loaded native library speaks. */
    public int gameFilesVersion() {
        return nativeGameFilesVersion();
    }

    /**
     * What a download would do, from file sizes only (nothing is written). Makes one network
     * request: call it off the main thread.
     */
    public String gameFilesPlan(String appId, String destDir, String stateDir) {
        return take(nativeGameFilesPlan(appId, destDir, stateDir));
    }

    /**
     * Downloads or resumes everything missing. Blocks until it finishes, fails or is cancelled:
     * run it on a background thread and poll {@link #gameFilesProgress} from another. One
     * download runs at a time per process; a second call answers {@code busy}.
     */
    public String gameFilesDownload(String appId, String destDir, String stateDir) {
        return trackedDownload(
                "game-files-download", () -> take(nativeGameFilesDownload(appId, destDir, stateDir)));
    }

    /**
     * The latest progress of the running or last download ({@code data} is null before any).
     * Returns at once; poll about twice a second from a thread other than the download's.
     */
    public String gameFilesProgress() {
        return take(nativeGameFilesProgress());
    }

    /**
     * Stops the running download after its current chunk is durable; a later download
     * continues. Returns at once.
     */
    public String gameFilesCancel() {
        return take(nativeGameFilesCancel());
    }

    /** Removes the checkpoints and part files in {@code stateDir} (never the game folder). */
    public String gameFilesCleanup(String stateDir) {
        return take(nativeGameFilesCleanup(stateDir));
    }

    /**
     * Compatibility (#324): downloads the files of an inline manifest through the same engine
     * and with the same rules as {@link #gameFilesDownload}.
     */
    public String downloadGameFiles(String manifestJson, String destDir) {
        return trackedDownload(
                "game-files", () -> take(nativeDownloadGameFiles(manifestJson, destDir)));
    }

    /** Compatibility (#324): what {@code destDir} holds of an inline manifest, read offline. */
    public String gameFilesStatus(String manifestJson, String destDir) {
        return take(nativeGameFilesStatus(manifestJson, destDir));
    }

    /**
     * Cancels a running download, waits until its call has returned and then releases the
     * native host. Because it returns only after the host is released, a new {@code SaveRelay}
     * created right afterwards is accepted. It can therefore block: call it off the main thread
     * whenever a download may be running. Idempotent.
     */
    @Override
    public void close() {
        synchronized (lifecycle) {
            if (closeRequested) return;
            closeRequested = true;
            while (activeDownloads > 0) {
                take(nativeGameFilesCancel());
                try {
                    lifecycle.wait(CANCEL_REPEAT_MS);
                } catch (InterruptedException interrupted) {
                    // Keep waiting for the download to return, as the Kotlin wrapper does.
                }
            }
        }
        releaseHost();
    }

    private interface DownloadCall {
        String run();
    }

    /** Runs a download call, counting it so {@link #close()} cannot release the host under it. */
    private String trackedDownload(String command, DownloadCall call) {
        synchronized (lifecycle) {
            if (closeRequested) {
                return "{\"ok\":false,\"command\":\"" + command + "\",\"error\":{\"class\":\"fatal\","
                        + "\"code\":\"usage\",\"message\":\"SaveRelay is closed\"}}";
            }
            activeDownloads++;
        }
        try {
            return call.run();
        } finally {
            synchronized (lifecycle) {
                activeDownloads--;
                lifecycle.notifyAll();
            }
        }
    }

    private void releaseHost() {
        synchronized (REGISTRY) {
            if (current == this) {
                current = null;
                nativeShutdown();
            }
        }
    }

    private String take(long pointer) {
        if (pointer == 0L) return "";
        try {
            return nativeRead(pointer);
        } finally {
            nativeFree(pointer);
        }
    }

    private native long nativeInit(String home, String data, String config, String documents, SaveRelayHost host);

    private native String nativeRead(long pointer);

    private native void nativeFree(long pointer);

    private native void nativeShutdown();

    private native long nativePull(String manifestJson, String savesDir, String resolve);

    private native long nativePush(String manifestJson, String savesDir, String resolve);

    private native long nativeStatus(String manifestJson, String savesDir);

    private native long nativeSetup(String server, String user, String password, String device, String root);

    private native long nativeSignInStart(String service, String redirectUri, String device, String root);

    private native long nativeSignInFinish(String redirectUrl);

    private native long nativeGameFilesPlan(String appId, String destDir, String stateDir);

    private native long nativeGameFilesDownload(String appId, String destDir, String stateDir);

    private native long nativeGameFilesProgress();

    private native long nativeGameFilesCancel();

    private native long nativeGameFilesCleanup(String stateDir);

    private native int nativeGameFilesVersion();

    private native long nativeDownloadGameFiles(String manifestJson, String destDir);

    private native long nativeGameFilesStatus(String manifestJson, String destDir);
}
