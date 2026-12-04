package app.pikpakphotos.ui

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class ShareStagingTest {
    private fun tmp() = Files.createTempDirectory("stage").toFile()

    @Test
    fun nameClashGetsSuffixBeforeExtension() {
        val root = tmp()
        val src = File(root, "a.bin").apply { writeText("x") }
        val st = ShareStaging(File(root, "s"))
        assertEquals("IMG.jpg", st.stage(src, "IMG.jpg").name)
        assertEquals("IMG (2).jpg", st.stage(src, "IMG.jpg").name)
        assertEquals("IMG (3).jpg", st.stage(src, "IMG.jpg").name)
        st.stage(src, "noext")
        assertEquals("noext (2)", st.stage(src, "noext").name)
    }

    @Test
    fun stagedFileSurvivesSourceDeletion() {
        val root = tmp()
        val src = File(root, "a.bin").apply { writeText("data") }
        val staged = ShareStaging(File(root, "s")).stage(src, "p.jpg")
        src.delete()
        assertEquals("data", staged.readText())
    }

    @Test
    fun beginRemovesPreviousShares() {
        val root = tmp()
        val old = File(root, "old").apply { mkdirs() }
        File(old, "f").writeText("x")
        ShareStaging.begin(root)
        assertFalse(old.exists())
    }
}
