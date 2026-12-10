package io.github.acnhrecomp;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

/**
 * Minimal exported deep-link trampoline receiving {@code acnhrecomp://signed-in} OAuth redirects from the browser.
 *
 * <p>Validates the exact scheme and host and forwards <em>only</em> the {@link Uri} to {@link Home},
 * preventing external callers from injecting arbitrary parameters into the main launcher activity (#364).
 */
public class SignInReturn extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Uri uri = getIntent().getData();
        if (uri != null && "acnhrecomp".equals(uri.getScheme()) && "signed-in".equals(uri.getHost())) {
            startActivity(new Intent(this, Home.class).setData(uri));
        }
        finish();
    }
}
