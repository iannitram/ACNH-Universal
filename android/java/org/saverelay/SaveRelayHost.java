/**
 * Java port of {@code iannitram/save-relay} ({@code SaveRelay.kt / SaveRelayHost}, MIT: {@code third_party/save-relay/LICENSE},
 * revision {@code 1bb84b888f43c531afe3181b0888098979df71cb}), preserving exact JNI signatures for {@code save_relay_jni.c}.
 */
package org.saverelay;

/**
 * Host callback contract supplied by the Android app ({@code Relay}) to {@code save-relay}'s C/JNI bridge.
 *
 * <p>Ported from {@code iannitram/save-relay} (MIT, revision {@code 1bb84b888f43c531afe3181b0888098979df71cb})
 * with exact method names and JVM descriptors looked up by {@code save_relay_jni.c}.
 */
public interface SaveRelayHost {
    /** Retrieve the stored secret bytes for {@code account}, or {@code null} if absent. */
    byte[] credentialGet(String account);

    /** Persist {@code secret} for {@code account} in private storage; return {@code true} on success. */
    boolean credentialSet(String account, String secret);

    /** Remove any stored secret for {@code account}; return {@code true} on success. */
    boolean credentialDelete(String account);

    /** Execute an HTTP(S) request and return {@link SaveRelayResponse#toWire()}, or {@code null} on transport failure. */
    byte[] http(String method, String url, String headers, byte[] body, long maxResponseBytes);
}
