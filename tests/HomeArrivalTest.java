// What the home screen does when it comes up while the game may be running (android/java HomeArrival): back to the
// game (#758), or the game ended for "Change game folder" (#838). Run by ctest (home_arrival) where there is a JDK:
// java -cp <classes> io.github.acnhrecomp.HomeArrivalTest
package io.github.acnhrecomp;

public class HomeArrivalTest {
    private static int failed;

    private static void expect(int want, boolean cpuOk, boolean error, boolean running, boolean pick, String what) {
        int got = HomeArrival.decide(cpuOk, error, running, pick);
        if (got == want) return;
        failed++;
        System.err.println("FAILED: " + what + ": got " + got + ", want " + want);
    }

    public static void main(String[] args) {
        final int on = HomeArrival.CARRY_ON, back = HomeArrival.BACK_TO_GAME, end = HomeArrival.END_GAME;
        // #838: the shortcut while the game runs ends it (the bounded push), never a second NativeActivity.
        expect(end, true, false, true, true, "Change game folder while the game runs");
        // #758: anything else that brings Home up while the game runs gives way to the game.
        expect(back, true, false, true, false, "launcher icon, notification or sign-in return while the game runs");
        // No game running: Home as before (pick shows its own screen; no pick may go straight into the game).
        expect(on, true, false, false, true, "Change game folder with no game running");
        expect(on, true, false, false, false, "launcher icon with no game running");
        // An error the game sends is shown, pick or not.
        expect(on, true, true, true, false, "the game's own error");
        expect(on, true, true, true, true, "the game's own error with pick");
        // A processor that cannot run the native code: no game, Home says why.
        expect(on, false, false, true, true, "processor too old, pick");
        expect(on, false, false, true, false, "processor too old");
        if (failed > 0) {
            System.err.println(failed + " failed");
            System.exit(1);
        }
        System.out.println("HomeArrivalTest: all passed");
    }
}
