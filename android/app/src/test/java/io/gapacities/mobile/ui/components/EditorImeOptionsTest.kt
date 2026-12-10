package io.gapacities.mobile.ui.components

import android.view.inputmethod.EditorInfo
import org.junit.Assert.assertEquals
import org.junit.Test

class EditorImeOptionsTest {
    @Test
    fun voiceTypingAllowedOmitsTheIncognitoFlagAndPreservesEditorActions() {
        assertEquals(
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_DONE,
            editorImeOptions(singleLine = true, isPassword = false, voiceTypingAllowed = true),
        )
        assertEquals(
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_NONE,
            editorImeOptions(singleLine = false, isPassword = false, voiceTypingAllowed = true),
        )
    }

    @Test
    fun protectedFieldsRetainTheIncognitoFlag() {
        val protectedOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        assertEquals(
            protectedOptions or EditorInfo.IME_ACTION_DONE,
            editorImeOptions(singleLine = true, isPassword = false, voiceTypingAllowed = false),
        )
        assertEquals(
            protectedOptions or EditorInfo.IME_ACTION_NONE,
            editorImeOptions(singleLine = false, isPassword = false, voiceTypingAllowed = false),
        )
    }

    @Test
    fun passwordRetainsTheIncognitoFlagEvenWithVoiceTypingAllowed() {
        assertEquals(
            EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or
                EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_DONE,
            editorImeOptions(singleLine = true, isPassword = true, voiceTypingAllowed = true),
        )
    }
}
