package io.github.acnhrecomp;

/**
 * Pure-Java decision table governing how {@link Home} behaves when launched while {@code libacnh.so}
 * may already be running a {@code NativeActivity} in the same process (#758, #838).
 *
 * <p>Isolated from Android SDK types so {@code tests/HomeArrivalTest.java} can verify every state
 * transition directly under desktop CTest.
 */
final class HomeArrival {
    private HomeArrival() {}

    // Home carries on as usual: its own screen, the save sync pull, or straight into the game.
    static final int CARRY_ON = 0;
    // Back to the game: it is running, and a second NativeActivity on its window would freeze the picture (#758).
    static final int BACK_TO_GAME = 1;
    // "Change game folder" (the launcher shortcut, extra pick=true) while the game runs (#838): the game ends as when
    // Android destroys it (the bounded save push, #354), and Home comes back in a new process with its own screen.
    static final int END_GAME = 2;

    // `cpuOk`: the native code runs on this processor (without it there is no game to run). `error`: the game itself
    // sent Home a reason it cannot start, which is shown. `gameRunning`: Home.nativeGameRunning. `pick`: the intent's
    // pick extra.
    /**
     * Select the arrival action ({@link #CARRY_ON}, {@link #BACK_TO_GAME}, or {@link #END_GAME}) for {@link Home}.
     */
    static int decide(boolean cpuOk, boolean error, boolean gameRunning, boolean pick) {
        if (!cpuOk || error || !gameRunning) return CARRY_ON;
        return pick ? END_GAME : BACK_TO_GAME;
    }
}
