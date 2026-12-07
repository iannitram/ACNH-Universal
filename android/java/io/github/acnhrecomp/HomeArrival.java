// What the home screen (Home) does when it comes up, as far as a game already running in this process decides it.
// Plain Java with no Android classes, so tests/HomeArrivalTest.java checks it on a computer.
package io.github.acnhrecomp;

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
    static int decide(boolean cpuOk, boolean error, boolean gameRunning, boolean pick) {
        if (!cpuOk || error || !gameRunning) return CARRY_ON;
        return pick ? END_GAME : BACK_TO_GAME;
    }
}
