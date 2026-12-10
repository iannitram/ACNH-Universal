/**
 * Java port of {@code iannitram/save-relay} ({@code SaveRelay.kt / SaveRelayResponse}, MIT: {@code third_party/save-relay/LICENSE},
 * revision {@code 1bb84b888f43c531afe3181b0888098979df71cb}), preserving exact JNI signatures for {@code save_relay_jni.c}.
 */
package org.saverelay;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

/**
 * Big-endian binary wire serializer for HTTP responses returned across JNI to {@code save_relay_jni.c}.
 *
 * <p>Ported from {@code iannitram/save-relay} (MIT, revision {@code 1bb84b888f43c531afe3181b0888098979df71cb});
 * encodes {@code [u32 status][u32 header_len][utf8 headers][raw body]}.
 */
public final class SaveRelayResponse {
    public final int status;
    public final String headers;
    public final byte[] body;

    public SaveRelayResponse(int status, String headers, byte[] body) {
        this.status = status;
        this.headers = headers;
        this.body = body == null ? new byte[0] : body;
    }

    /** Serialize this HTTP response into the big-endian wire buffer consumed by {@code save_relay_jni.c}. */
    public byte[] toWire() {
        byte[] headerBytes = (headers == null ? "" : headers).getBytes(StandardCharsets.UTF_8);
        ByteBuffer wire = ByteBuffer.allocate(8 + headerBytes.length + body.length).order(ByteOrder.BIG_ENDIAN);
        wire.putInt(status);
        wire.putInt(headerBytes.length);
        wire.put(headerBytes);
        wire.put(body);
        return wire.array();
    }
}
