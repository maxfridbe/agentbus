package dev.agentbus.panel

import android.content.Context
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.MotionEvent
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/** The panel's own on-screen keyboard, typing into [into]. Paste and voice are beside it, in the screen. */
class Osk(context: Context, private val into: EditText) : LinearLayout(context) {
    private var shift = false
    private var symbols = false
    private val repeat = Handler(Looper.getMainLooper())

    init {
        orientation = VERTICAL
        build()
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    private fun type(s: String) {
        val a = maxOf(0, minOf(into.selectionStart, into.selectionEnd))
        val b = maxOf(0, maxOf(into.selectionStart, into.selectionEnd))
        into.text.replace(a, b, s)
    }

    private fun backspace() {
        val a = minOf(into.selectionStart, into.selectionEnd)
        val b = maxOf(into.selectionStart, into.selectionEnd)
        if (b > a) into.text.delete(a, b)
        else if (a > 0) {
            // a whole character, also one made of two halves (emoji)
            val n = Character.charCount(Character.codePointBefore(into.text, a))
            into.text.delete(a - n, a)
        }
    }

    private fun key(label: String, weight: Float, color: String, press: () -> Unit) = TextView(context).apply {
        text = label
        textSize = 18f
        typeface = Typeface.create("sans-serif-condensed", Typeface.BOLD)
        setTextColor(Color.BLACK)
        gravity = Gravity.CENTER
        background = GradientDrawable().apply {
            setColor(Color.parseColor(color))
            cornerRadius = dp(8).toFloat()
        }
        isClickable = true
        setOnClickListener { press() }
        layoutParams = LayoutParams(0, dp(46), weight).apply { setMargins(dp(2), dp(2), dp(2), dp(2)) }
    }

    /** held, it goes on deleting */
    private fun eraser(): TextView = key("⌫", 1.5f, "#DF696A") {}.apply {
        val again = object : Runnable {
            override fun run() {
                backspace()
                repeat.postDelayed(this, 60)
            }
        }
        setOnTouchListener { _, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    backspace()
                    repeat.postDelayed(again, 450)
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> repeat.removeCallbacks(again)
            }
            true
        }
    }

    private fun build() {
        removeAllViews()
        val rows = if (symbols) listOf("1234567890", "@#$%&*-+()", "!\"':;/?_=", "[]{}<>\\|~^`")
        else listOf("1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm")
        rows.forEachIndexed { i, chars ->
            val row = LinearLayout(context)
            if (!symbols && i == 3) {
                row.addView(key("⇧", 1.5f, if (shift) "#F4AE62" else "#B8A0DE") {
                    shift = !shift
                    build()
                })
            }
            for (c in chars) {
                val s = if (shift && !symbols) c.uppercase() else c.toString()
                row.addView(key(s, 1f, "#839ED0") {
                    type(s)
                    if (shift) {
                        shift = false
                        build()
                    }
                })
            }
            if (i == 3) row.addView(eraser())
            addView(row, LayoutParams(-1, -2))
        }
        val last = LinearLayout(context)
        last.addView(key(if (symbols) "ABC" else "?123", 1.8f, "#B8A0DE") {
            symbols = !symbols
            build()
        })
        last.addView(key(",", 1f, "#839ED0") { type(",") })
        last.addView(key("space", 4.5f, "#839ED0") { type(" ") })
        last.addView(key(".", 1f, "#839ED0") { type(".") })
        last.addView(key("⏎", 1.8f, "#B8A0DE") { type("\n") })
        addView(last, LayoutParams(-1, -2))
    }
}
