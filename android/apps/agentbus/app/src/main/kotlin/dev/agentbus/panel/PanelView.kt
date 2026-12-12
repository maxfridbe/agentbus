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

    override fun onTouchEvent(e: MotionEvent): Boolean {
        // every finger, by its id: the first down (0), another down (4: a pinch), each one up (1), all of them
        // moving (2), the whole touch taken away (3); the panel follows the one it wants and ignores the rest
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                requestFocus()
                Native.touch(0, e.getPointerId(0), e.getX(0), e.getY(0))
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                val i = e.actionIndex
                Native.touch(4, e.getPointerId(i), e.getX(i), e.getY(i))
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val i = e.actionIndex
                Native.touch(1, e.getPointerId(i), e.getX(i), e.getY(i))
            }
            MotionEvent.ACTION_MOVE -> {
                for (i in 0 until e.pointerCount) Native.touch(2, e.getPointerId(i), e.getX(i), e.getY(i))
            }
            MotionEvent.ACTION_CANCEL -> Native.touch(3, -1, 0f, 0f)
            else -> return true
        }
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
