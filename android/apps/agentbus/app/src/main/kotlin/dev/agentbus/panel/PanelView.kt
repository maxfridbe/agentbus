package dev.agentbus.panel

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import java.nio.ByteBuffer

/** The screen the panel draws, its touches, and what the phone's keyboard types into it. */
class PanelView(context: Context) : View(context) {
    private var bitmap: Bitmap? = null
    private var pixels: ByteBuffer? = null

    init {
        isFocusable = true
        isFocusableInTouchMode = true
        // (Android would wash the focused view out once a key is pressed)
        defaultFocusHighlightEnabled = false
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        if (w <= 0 || h <= 0) return
        bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        pixels = ByteBuffer.allocateDirect(w * h * 4)
        Native.resize(w, h, resources.displayMetrics.density)
    }

    override fun onDraw(canvas: Canvas) {
        val bitmap = bitmap ?: return
        val pixels = pixels ?: return
        Native.draw(pixels)
        pixels.rewind()
        bitmap.copyPixelsFromBuffer(pixels)
        canvas.drawBitmap(bitmap, 0f, 0f, null)
    }

    /** the finger the panel follows, -1 for none */
    private var finger = -1

    override fun onTouchEvent(e: MotionEvent): Boolean {
        // one finger: the panel follows the first, until that one lifts (others may come and go)
        var index = 0
        val action = when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                finger = e.getPointerId(0)
                requestFocus()
                0
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                index = e.actionIndex
                if (e.getPointerId(index) != finger) return true
                1
            }
            MotionEvent.ACTION_MOVE -> {
                index = e.findPointerIndex(finger)
                if (index < 0) return true
                2
            }
            MotionEvent.ACTION_CANCEL -> 3
            else -> return true
        }
        Native.touch(action, finger, e.getX(index), e.getY(index))
        if (action == 1 || action == 3) finger = -1
        Bridge.get(context).wake()
        return true
    }

    private fun typed() = Bridge.get(context).wake()

    override fun onKeyDown(code: Int, event: KeyEvent): Boolean {
        val key = when (code) {
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 0
            KeyEvent.KEYCODE_DEL -> 1
            KeyEvent.KEYCODE_ESCAPE -> 2
            KeyEvent.KEYCODE_DPAD_LEFT -> 3
            KeyEvent.KEYCODE_DPAD_RIGHT -> 4
            KeyEvent.KEYCODE_DPAD_UP -> 5
            KeyEvent.KEYCODE_DPAD_DOWN -> 6
            KeyEvent.KEYCODE_TAB -> 7
            else -> {
                val c = event.unicodeChar
                if (c == 0 || event.isCtrlPressed) return super.onKeyDown(code, event)
                Native.text(String(Character.toChars(c)), false)
                typed()
                return true
            }
        }
        Native.key(key)
        typed()
        return true
    }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(info: EditorInfo): InputConnection {
        info.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        info.imeOptions = EditorInfo.IME_ACTION_SEND or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return object : BaseInputConnection(this, false) {
            override fun commitText(text: CharSequence, position: Int): Boolean {
                Native.text(text.toString(), false)
                typed()
                return true
            }

            override fun setComposingText(text: CharSequence, position: Int): Boolean {
                Native.text(text.toString(), true)
                typed()
                return true
            }

            override fun finishComposingText(): Boolean {
                Native.composed()
                return true
            }

            override fun deleteSurroundingText(before: Int, after: Int): Boolean {
                repeat(minOf(before, 4000)) { Native.key(1) }
                typed()
                return true
            }

            override fun performEditorAction(action: Int): Boolean {
                Native.key(0)
                typed()
                return true
            }
        }
    }
}
