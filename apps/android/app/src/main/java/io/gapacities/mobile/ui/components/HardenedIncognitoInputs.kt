package io.gapacities.mobile.ui.components

import android.content.Context
import android.content.Intent
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.os.Build
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.util.TypedValue
import android.view.ActionMode
import android.view.Gravity
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.TextAttribute
import android.widget.EditText
import androidx.annotation.RequiresApi
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.doOnAttach
import io.gapacities.mobile.security.SensitiveClipboardHelper

private const val HARDENED_WATCHER_TAG_KEY = 0x5A71_0001

internal fun editorImeOptions(singleLine: Boolean, isPassword: Boolean, voiceTypingAllowed: Boolean): Int {
    val action = if (singleLine) EditorInfo.IME_ACTION_DONE else EditorInfo.IME_ACTION_NONE
    val noPersonalizedLearning = if (voiceTypingAllowed && !isPassword) {
        0
    } else {
        EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
    }
    return EditorInfo.IME_FLAG_NO_EXTRACT_UI or action or noPersonalizedLearning
}

/**
 * Hardened OS-Level Incognito Text Input (`HardenedIncognitoEditText`).
 *
 * Applies Android platform input and selection protections:
 * 1. [EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING] requests that the keyboard avoid personalized
 *    learning. [voiceTypingAllowed] omits this request for eligible text fields so keyboards
 *    such as Gboard can offer voice typing. Password fields always request no learning.
 * 2. [InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS] requests that the keyboard suppress suggestions.
 *    [isPassword] uses [InputType.TYPE_TEXT_VARIATION_PASSWORD] to mask text.
 * 3. `IMPORTANT_FOR_AUTOFILL_NO` & `IMPORTANT_FOR_CONTENT_CAPTURE_NO` — blocks third-party Autofill
 *    services and Android System Intelligence screen-text harvesting.
 * 4. Strips `Intent.ACTION_PROCESS_TEXT` items from the floating text selection menu so installed
 *    third-party translation/dictionary apps never receive selected vault text, and routes `Copy`
 *    through `SensitiveClipboardHelper` (`EXTRA_IS_SENSITIVE = true` + 45s auto-clear)!
 */
@Composable
fun HardenedIncognitoEditText(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    hint: String = "",
    textColor: Color,
    hintColor: Color,
    textSizeSp: Float = 16f,
    isBold: Boolean = false,
    isMonospace: Boolean = false,
    singleLine: Boolean = false,
    isPassword: Boolean = false,
    onFocusChanged: ((Boolean) -> Unit)? = null,
    focusOnAttach: Boolean = false,
    lineSpacingMultiplier: Float = 1f,
    onBackspaceAtStart: ((String) -> Boolean)? = null,
    onEnter: ((String, Int, Int) -> Boolean)? = null,
    requestedCursorPosition: Int? = null,
    onCursorPositionApplied: (() -> Unit)? = null,
    voiceTypingAllowed: Boolean = false,
) {
    val fieldImeOptions = editorImeOptions(singleLine, isPassword, voiceTypingAllowed)
    val currentOnValueChange by rememberUpdatedState(onValueChange)
    val currentOnFocusChanged by rememberUpdatedState(onFocusChanged)
    val currentOnBackspaceAtStart by rememberUpdatedState(onBackspaceAtStart)
    val currentOnEnter by rememberUpdatedState(onEnter)
    val currentOnCursorPositionApplied by rememberUpdatedState(onCursorPositionApplied)

    AndroidView(
        modifier = modifier.fillMaxWidth(),
        factory = { context ->
            IncognitoEditText(
                context,
                onBackspaceAtStart = { currentOnBackspaceAtStart?.invoke(it) == true },
                onEnter = { text, start, end -> currentOnEnter?.invoke(text, start, end) == true },
                onCursorPositionApplied = { currentOnCursorPositionApplied?.invoke() },
            ).apply {
                background = ColorDrawable(android.graphics.Color.TRANSPARENT)
                setPadding(0, 6, 0, 6)
                gravity = Gravity.TOP or Gravity.START
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    importantForContentCapture = View.IMPORTANT_FOR_CONTENT_CAPTURE_NO
                }

                imeOptions = fieldImeOptions

                inputType = when {
                    isPassword -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
                    singleLine -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                    else -> InputType.TYPE_CLASS_TEXT or
                        InputType.TYPE_TEXT_FLAG_MULTI_LINE or
                        InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                }

                // Strip external `ACTION_PROCESS_TEXT` plugins & harden `Copy` / `Cut`
                customSelectionActionModeCallback = object : ActionMode.Callback {
                    override fun onCreateActionMode(mode: ActionMode?, menu: Menu?): Boolean {
                        stripExternalProcessTextItems(menu)
                        return true
                    }

                    override fun onPrepareActionMode(mode: ActionMode?, menu: Menu?): Boolean {
                        stripExternalProcessTextItems(menu)
                        return true
                    }

                    override fun onActionItemClicked(mode: ActionMode?, item: MenuItem?): Boolean {
                        val id = item?.itemId ?: return false
                        if (id == android.R.id.copy || id == android.R.id.cut) {
                            val start = selectionStart.coerceAtLeast(0)
                            val end = selectionEnd.coerceAtLeast(0)
                            val min = minOf(start, end)
                            val max = maxOf(start, end)
                            if (max > min) {
                                val selected = text?.subSequence(min, max)?.toString().orEmpty()
                                SensitiveClipboardHelper.copySensitiveText(
                                    context = context,
                                    userVisibleLabel = "vault_selection",
                                    text = selected,
                                )
                                if (id == android.R.id.cut) {
                                    editableText?.delete(min, max)
                                }
                                mode?.finish()
                                return true
                            }
                        }
                        return false
                    }

                    override fun onDestroyActionMode(mode: ActionMode?) = Unit
                }

                setOnFocusChangeListener { _, hasFocus ->
                    currentOnFocusChanged?.invoke(hasFocus)
                }

                val watcher = object : TextWatcher {
                    var internalSync = false
                    override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                    override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
                    override fun afterTextChanged(s: Editable?) {
                        if (internalSync) return
                        val next = s?.toString().orEmpty()
                        currentOnValueChange(next)
                    }
                }
                setTag(HARDENED_WATCHER_TAG_KEY, watcher)
                addTextChangedListener(watcher)
                if (focusOnAttach) {
                    doOnAttach {
                        post {
                            if (isAttachedToWindow && requestFocus()) {
                                context.getSystemService(InputMethodManager::class.java)
                                    ?.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
                            }
                        }
                    }
                }
            }
        },
        update = { edit ->
            if (edit.imeOptions != fieldImeOptions) {
                edit.imeOptions = fieldImeOptions
                if (edit.isFocused) {
                    edit.context.getSystemService(InputMethodManager::class.java)?.restartInput(edit)
                }
            }
            edit.hint = hint
            edit.setTextColor(textColor.toArgb())
            edit.setHintTextColor(hintColor.toArgb())
            edit.setTextSize(TypedValue.COMPLEX_UNIT_SP, textSizeSp)
            edit.setLineSpacing(0f, lineSpacingMultiplier)
            edit.typeface = when {
                isMonospace && isBold -> Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
                isMonospace -> Typeface.MONOSPACE
                isBold -> Typeface.DEFAULT_BOLD
                else -> Typeface.DEFAULT
            }

            val currentText = edit.text?.toString().orEmpty()
            if (currentText != value) {
                val watcher = edit.getTag(HARDENED_WATCHER_TAG_KEY)
                // Prevent feedback loop while preserving cursor offset
                val prevSel = edit.selectionStart.coerceAtLeast(0)
                @Suppress("UNCHECKED_CAST")
                edit.removeTextChangedListener(watcher as TextWatcher)
                edit.setText(value)
                edit.setSelection(prevSel.coerceAtMost(value.length))
                edit.addTextChangedListener(watcher)
            }
            edit.updateRequestedCursorPosition(requestedCursorPosition)
        },
    )
}

private class IncognitoEditText(
    context: Context,
    private val onBackspaceAtStart: (String) -> Boolean,
    private val onEnter: (String, Int, Int) -> Boolean,
    private val onCursorPositionApplied: () -> Unit,
) : EditText(context) {
    private var requestedCursorPosition: Int? = null

    fun updateRequestedCursorPosition(position: Int?) {
        if (requestedCursorPosition == position) return
        requestedCursorPosition = position
        if (position != null) {
            doOnAttach {
                post {
                    if (isAttachedToWindow && requestedCursorPosition == position && requestFocus()) {
                        setSelection(position.coerceIn(0, length()))
                        onCursorPositionApplied()
                        context.getSystemService(InputMethodManager::class.java)
                            ?.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
                    }
                }
            }
        }
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (event.hasNoModifiers()) {
            when (keyCode) {
                KeyEvent.KEYCODE_DEL -> if (handleBackspaceAtStart()) return true
                KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> if (handleEnter()) return true
            }
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val connection = super.onCreateInputConnection(outAttrs) ?: return null
        // Soft keyboards can edit or submit text without sending key events.
        return object : InputConnectionWrapper(connection, false) {
            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean =
                (beforeLength > 0 && afterLength == 0 && handleBackspaceAtStart()) ||
                    super.deleteSurroundingText(beforeLength, afterLength)

            override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
                (beforeLength > 0 && afterLength == 0 && handleBackspaceAtStart()) ||
                    super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)

            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean =
                (text?.contentEquals("\n") == true && handleEnter()) || super.commitText(text, newCursorPosition)

            @RequiresApi(Build.VERSION_CODES.TIRAMISU)
            override fun commitText(text: CharSequence, newCursorPosition: Int, textAttribute: TextAttribute?): Boolean =
                (text.contentEquals("\n") && handleEnter()) ||
                    super.commitText(text, newCursorPosition, textAttribute)

            override fun performEditorAction(actionCode: Int): Boolean =
                ((actionCode == EditorInfo.IME_NULL || actionCode == EditorInfo.IME_ACTION_NONE) && handleEnter()) ||
                    super.performEditorAction(actionCode)
        }
    }

    private fun handleBackspaceAtStart(): Boolean {
        val text = editableText ?: return false
        return isFocused && selectionStart == 0 && selectionEnd == 0 &&
            BaseInputConnection.getComposingSpanStart(text) < 0 && onBackspaceAtStart(text.toString())
    }

    private fun handleEnter(): Boolean {
        val text = editableText ?: return false
        val start = minOf(selectionStart, selectionEnd)
        val end = maxOf(selectionStart, selectionEnd)
        return isFocused && start >= 0 && end <= text.length &&
            BaseInputConnection.getComposingSpanStart(text) < 0 && onEnter(text.toString(), start, end)
    }
}

private fun stripExternalProcessTextItems(menu: Menu?) {
    if (menu == null) return
    val toRemove = ArrayList<Int>()
    for (i in 0 until menu.size()) {
        val item = menu.getItem(i)
        val act = item.intent?.action
        if (act == Intent.ACTION_PROCESS_TEXT || act == Intent.ACTION_WEB_SEARCH || act == Intent.ACTION_SEND) {
            toRemove += item.itemId
        }
    }
    for (id in toRemove) {
        menu.removeItem(id)
    }
}
