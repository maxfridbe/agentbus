package dev.agentbus.panel

import java.nio.ByteBuffer

/** The panel itself: the Rust renderer and bus (widget/src, its Android side android.rs). Main thread only. */
object Native {
    init {
        System.loadLibrary("panel")
    }

    external fun init(bridge: Bridge, home: String, cache: String, name: String)
    external fun resize(width: Int, height: Int, density: Float)
    external fun draw(buffer: ByteBuffer)
    external fun touch(action: Int, id: Int, x: Float, y: Float)
    external fun text(text: String, composing: Boolean)
    external fun composed()
    external fun key(code: Int)
    external fun back(): Boolean
    external fun resumed(on: Boolean)
    external fun tick(): Boolean
    external fun wait(): Long
    external fun listen()
    external fun audio(frame: ShortArray): Boolean
    external fun listened(model: String)
    external fun say(text: String)
    external fun heard(ok: Boolean, text: String)
    external fun busFile(text: String)
    external fun shareFile(path: String)
    external fun attached(path: String)
    external fun shareText(text: String)
    external fun leave()
}
