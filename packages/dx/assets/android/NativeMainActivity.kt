// The Activity of a Dioxus Native (Blitz) app on Android: a NativeActivity, with
// no web view. A copy of blitz-shell/android/MainActivity.kt from the Gateway3B
// fork of Blitz (branch g3), whose Rust side it calls: keep the two the same.

package dev.dioxus.main

import android.app.NativeActivity
import android.content.Context
import android.content.res.Configuration
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.text.Selection
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.window.OnBackInvokedDispatcher

/**
 * The activity Blitz draws into: a NativeActivity, with what it leaves out.
 *
 * - The window is drawn edge to edge, and where the system's bars, cutouts and the
 *   keyboard cover it is reported to Blitz. Blitz keeps the page clear of them, or, for a
 *   page that asks for `viewport-fit=cover`, reports them as `env(safe-area-inset-*)`.
 * - A view for the soft keyboard to type into. A NativeActivity gives the keyboard no
 *   input connection, so only key events reach the app and most keyboards type nothing.
 *   What the keyboard composes, commits and deletes goes to Blitz as IME events.
 * - The system's Back. From Android 13 it may come as a back callback rather than the
 *   Back key (always from Android 16), which a NativeActivity does not pass on; it goes to
 *   Blitz as the Back key. Blitz closes the page's top popover with it, the page may
 *   handle it, and otherwise Blitz calls [blitzLeave].
 *
 * Blitz registers the `native` methods once its event loop runs (blitz-shell's
 * `src/android.rs`) and then calls [blitzReady]; nothing is reported before that.
 *
 * An app uses this as its `MainActivity` (with dx: `android_main_activity` in
 * Dioxus.toml names a copy of this file).
 */
class MainActivity : NativeActivity() {
    private lateinit var keyboardInput: KeyboardInput
    @Volatile private var ready = false
    private val handler = Handler(Looper.getMainLooper())
    private val hideKeyboard = Runnable { hideKeyboardNow() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        drawEdgeToEdge()
        preferFastestDisplayMode()
        // No text field has focus when the page starts, so no keyboard either, whatever
        // the window had before.
        window.setSoftInputMode(
            WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN or
                (window.attributes.softInputMode and
                    WindowManager.LayoutParams.SOFT_INPUT_MASK_ADJUST)
        )
        keyboardInput = KeyboardInput(this)
        addContentView(keyboardInput, ViewGroup.LayoutParams(1, 1))
        window.decorView.setOnApplyWindowInsetsListener { view, insets ->
            reportInsets(insets)
            view.onApplyWindowInsets(insets)
        }
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT
            ) {
                if (ready) nativeBack() else moveTaskToBack(true)
            }
        }
    }

    /**
     * Asks for the display's fastest mode at its current resolution (120 Hz on a phone
     * that has it). Android gives each window a preferred mode, and some phones choose a
     * `NativeActivity`'s themselves: a OnePlus 12 class phone held this activity at 60 Hz
     * while the same app in a web view got 120 (2026-12-09), so Blitz scrolled at half the
     * web view's frame rate. The mode is the ceiling; the rate within it follows the
     * surface's own request (`FrameRateVote` in blitz-shell's `android.rs`), so a still
     * page still lets the display slow down.
     */
    private fun preferFastestDisplayMode() {
        val display = if (Build.VERSION.SDK_INT >= 30) {
            display
        } else {
            @Suppress("DEPRECATION")
            windowManager.defaultDisplay
        } ?: return
        val current = display.mode
        val fastest = display.supportedModes
            .filter {
                it.physicalWidth == current.physicalWidth &&
                    it.physicalHeight == current.physicalHeight
            }
            .maxByOrNull { it.refreshRate } ?: return
        window.attributes = window.attributes.also {
            it.preferredDisplayModeId = fastest.modeId
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        matchSystemBarIcons()
    }

    /** Under the status and navigation bars, as Android 15 draws every app. */
    private fun drawEdgeToEdge() {
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
        @Suppress("DEPRECATION")
        window.statusBarColor = Color.TRANSPARENT
        @Suppress("DEPRECATION")
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= 28) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        matchSystemBarIcons()
    }

    /** Dark icons over a light page, light icons over a dark one, following the system. */
    private fun matchSystemBarIcons() {
        val dark = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
            Configuration.UI_MODE_NIGHT_YES
        if (Build.VERSION.SDK_INT >= 30) {
            val light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            window.insetsController?.setSystemBarsAppearance(if (dark) 0 else light, light)
        } else {
            @Suppress("DEPRECATION")
            var flags = window.decorView.systemUiVisibility
            @Suppress("DEPRECATION")
            val light = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or
                (if (Build.VERSION.SDK_INT >= 26) View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR else 0)
            flags = if (dark) flags and light.inv() else flags or light
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = flags
        }
    }

    private fun reportInsets(insets: WindowInsets) {
        if (!ready) return
        if (Build.VERSION.SDK_INT >= 30) {
            val bars = insets.getInsets(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
            )
            val keyboard = insets.getInsets(WindowInsets.Type.ime())
            nativeInsets(bars.left, bars.top, bars.right, bars.bottom, keyboard.bottom)
        } else {
            // Before Android 11 the keyboard is part of the bottom inset: the stable inset
            // is the navigation bar alone.
            @Suppress("DEPRECATION")
            val bottom = insets.stableInsetBottom
            @Suppress("DEPRECATION")
            nativeInsets(
                insets.systemWindowInsetLeft,
                insets.systemWindowInsetTop,
                insets.systemWindowInsetRight,
                bottom,
                maxOf(0, insets.systemWindowInsetBottom - bottom),
            )
        }
    }

    /** Called by Blitz once the native methods are registered. */
    fun blitzReady() {
        ready = true
        runOnUiThread { window.decorView.requestApplyInsets() }
    }

    /** Which keyboard the next edit wants, as Blitz numbers them (see [inputTypeFor]). */
    @Volatile
    var inputKind = 0

    /** Called by Blitz before it shows the keyboard for a text field. */
    fun blitzSetInputKind(kind: Int) {
        inputKind = kind
    }

    /** The keyboard for each kind of text field Blitz reports, and its action key. */
    fun inputTypeFor(kind: Int): Pair<Int, Int> = when (kind) {
        1 -> InputType.TYPE_CLASS_TEXT to EditorInfo.IME_ACTION_SEARCH
        2 -> (InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS) to
            EditorInfo.IME_ACTION_DONE
        3 -> (InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI) to
            EditorInfo.IME_ACTION_GO
        4 -> InputType.TYPE_CLASS_PHONE to EditorInfo.IME_ACTION_DONE
        5 -> InputType.TYPE_CLASS_NUMBER to EditorInfo.IME_ACTION_DONE
        6 -> (InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_FLAG_DECIMAL or
            InputType.TYPE_NUMBER_FLAG_SIGNED) to EditorInfo.IME_ACTION_DONE
        7 -> (InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD) to
            (EditorInfo.IME_ACTION_DONE or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING)
        8 -> (InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_AUTO_CORRECT or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES) to
            EditorInfo.IME_ACTION_NONE
        else -> (InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_AUTO_CORRECT) to
            EditorInfo.IME_ACTION_DONE
    }

    /**
     * Called by Blitz when a text field takes focus: a new edit, so the keyboard's
     * suggestions start over.
     */
    fun blitzShowKeyboard() = runOnUiThread {
        handler.removeCallbacks(hideKeyboard)
        val manager = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        keyboardInput.requestFocus()
        manager.restartInput(keyboardInput)
        manager.showSoftInput(keyboardInput, 0)
    }

    /**
     * Called by Blitz when a text field loses focus. Waits a moment, so that moving focus
     * from one field to the next keeps the keyboard up rather than closing and reopening it.
     */
    fun blitzHideKeyboard() = runOnUiThread {
        handler.removeCallbacks(hideKeyboard)
        handler.postDelayed(hideKeyboard, 50)
    }

    /** Called by Blitz when nothing handled the system's Back: the app goes to the background. */
    fun blitzLeave() = runOnUiThread { moveTaskToBack(true) }

    private fun hideKeyboardNow() {
        val manager = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        manager.hideSoftInputFromWindow(keyboardInput.windowToken, 0)
        keyboardInput.clearFocus()
    }

    // Implemented in Rust (blitz-shell's src/android.rs). Lengths are in UTF-8 bytes.
    external fun nativeInsets(left: Int, top: Int, right: Int, bottom: Int, keyboard: Int)
    external fun nativeCommitText(text: String)
    external fun nativeSetComposingText(text: String, cursorBytes: Int)
    external fun nativeDeleteSurrounding(beforeBytes: Int, afterBytes: Int)
    external fun nativeBack()
}

/** An invisible view the soft keyboard types into. */
class KeyboardInput(private val activity: MainActivity) : View(activity) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        val (inputType, action) = activity.inputTypeFor(activity.inputKind)
        outAttrs.inputType = inputType
        outAttrs.imeOptions = action or EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI
        outAttrs.initialSelStart = 0
        outAttrs.initialSelEnd = 0
        return KeyboardConnection(this, activity)
    }
}

/**
 * Passes on what the keyboard does to the text, and keeps its own copy (the base class's
 * editable) so that the keyboard can read back what it has typed.
 */
class KeyboardConnection(view: View, private val activity: MainActivity) :
    BaseInputConnection(view, true) {

    private fun bytes(text: CharSequence) = text.toString().toByteArray(Charsets.UTF_8).size

    override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
        activity.nativeSetComposingText(text.toString(), bytes(text))
        return super.setComposingText(text, newCursorPosition)
    }

    override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
        activity.nativeCommitText(text.toString())
        return super.commitText(text, newCursorPosition)
    }

    /** The composing text stays as it is: committed. */
    override fun finishComposingText(): Boolean {
        val editable = editable
        if (editable != null) {
            val start = getComposingSpanStart(editable)
            val end = getComposingSpanEnd(editable)
            if (start in 0 until end) {
                activity.nativeCommitText(editable.subSequence(start, end).toString())
            }
        }
        return super.finishComposingText()
    }

    /** Text already typed becomes composing again (a keyboard does this to correct a word). */
    override fun setComposingRegion(start: Int, end: Int): Boolean {
        val editable = editable ?: return super.setComposingRegion(start, end)
        val from = minOf(start, end).coerceIn(0, editable.length)
        val to = maxOf(start, end).coerceIn(0, editable.length)
        val caret = Selection.getSelectionStart(editable).coerceIn(from, to)
        if (from < to) {
            val region = editable.subSequence(from, to)
            activity.nativeDeleteSurrounding(
                bytes(editable.subSequence(from, caret)),
                bytes(editable.subSequence(caret, to)),
            )
            activity.nativeSetComposingText(region.toString(), bytes(region.subSequence(0, caret - from)))
        }
        return super.setComposingRegion(start, end)
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        val editable = editable
        if (editable != null) {
            val start = Selection.getSelectionStart(editable).coerceAtLeast(0)
            val end = Selection.getSelectionEnd(editable).coerceAtLeast(start)
            val before = editable.subSequence(maxOf(0, start - beforeLength), start)
            val after = editable.subSequence(end, minOf(editable.length, end + afterLength))
            activity.nativeDeleteSurrounding(bytes(before), bytes(after))
        }
        return super.deleteSurroundingText(beforeLength, afterLength)
    }
}
