// Ported to Java from iannitram/save-relay (MIT: third_party/save-relay/LICENSE), revision
// 1bb84b888f43c531afe3181b0888098979df71cb, bindings/android/src/main/kotlin/org/saverelay/SaveRelayHost.kt: one HTTP
// answer in the wire format its JNI glue reads (status and header length as big-endian 32-bit numbers, the
// "Name: value" header lines, then the body).
package org.saverelay;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

public final class SaveRelayResponse {
    public final int status;
    public final String headers;
    public final byte[] body;

    public SaveRelayResponse(int status, String headers, byte[] body) {
        this.status = status;
        this.headers = headers;
        this.body = body == null ? new byte[0] : body;
    }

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
