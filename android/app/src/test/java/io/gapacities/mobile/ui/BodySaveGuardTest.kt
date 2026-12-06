package io.gapacities.mobile.ui

import io.gapacities.mobile.data.BodySaveDraftUi
import io.gapacities.mobile.data.DailyNoteDraftUi
import io.gapacities.mobile.data.GapacitiesParsers
import org.json.JSONObject
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BodySaveGuardTest {
    @Test
    fun savedBodyBaselineRefusesAReplacementThatWouldOverwriteRemoteSiblingProperties() {
        val paragraph = block("paragraph", "First local edit")
        val toggle = block("toggle", "Outline", """{"collapsed":false,"details":"Original details"}""")
        val baseline = listOf(paragraph, toggle)
        val localEdit = paragraph.copy(content = "Second local edit")
        val remoteToggle = toggle.copy(rawPropsJson = """{"collapsed":false,"details":"New laptop details"}""")
        val latest = listOf(paragraph, remoteToggle)

        assertFalse(dailyNoteDraftHasBlockConflict(baseline, baseline, listOf(localEdit, toggle)))
        assertTrue(dailyNoteDraftHasBlockConflict(baseline, latest, listOf(localEdit, toggle)))
        assertFalse(dailyNoteDraftHasBlockConflict(baseline, latest, listOf(localEdit, remoteToggle)))
    }

    @Test
    fun failedSaveNavigationGuardCoversBothSavedObjectsAndVirtualDailyNotes() {
        val objectDetail = GapacitiesParsers.parseObjectDetail(JSONObject("""{"object":{"id":"saved-note"}}"""))
        val baseline = listOf(block("paragraph", "Saved text"))
        val editing = StudioUiState(activeObject = objectDetail.copy(
            blocks = listOf(block("paragraph", "Unsaved edit")),
            bodySaveDraft = BodySaveDraftUi(baseline),
        ))
        val failedBody = editing.copy(activeObject = requireNotNull(editing.activeObject).copy(
            bodySaveDraft = BodySaveDraftUi(baseline, saveFailed = true),
        ))
        val failedDailyNote = editing.copy(activeObject = objectDetail.copy(
            dailyNoteDraft = DailyNoteDraftUi(objectDetail.objectSummary, emptyList(), saveFailed = true),
        ))

        assertFalse(StudioUiState().editorSaveFailed())
        assertFalse(editing.editorSaveFailed())
        assertTrue(failedBody.editorSaveFailed())
        assertTrue(failedDailyNote.editorSaveFailed())
        assertFalse(failedBody.copy(activeObject = objectDetail).editorSaveFailed())
    }

    private fun block(type: String, content: String, props: String = "{}") = GapacitiesParsers.parseBlock(
        JSONObject().put("id", "$type-block").put("blockType", type)
            .put("content", content).put("props", JSONObject(props)),
    )
}
