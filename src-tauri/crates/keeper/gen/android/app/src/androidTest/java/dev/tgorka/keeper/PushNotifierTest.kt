package dev.tgorka.keeper

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.os.Build
import android.os.SystemClock
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/** What a notification of an agent leaves for the lock screen, where the system hides what is private. */
@RunWith(AndroidJUnit4::class)
class PushNotifierTest {
  private val context: Context = InstrumentationRegistry.getInstrumentation().targetContext
  private val manager = context.getSystemService(NotificationManager::class.java)
  private val tag = "test-lock-screen"

  @Before
  fun allowed() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      InstrumentationRegistry.getInstrumentation().uiAutomation
        .grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
    }
    PushNotifier.prepare(
      context,
      "keeper-agents",
      "Agent approvals and answers",
      "What agents ask and answer",
      JSONObject("""{"tag":"keeper","group":"keeper","title":"keeper","body":"Open keeper to see what arrived."}"""),
      JSONObject("""{"tag":"","group":"keeper","title":"keeper","body":"Finish in keeper."}"""),
    )
  }

  @After
  fun gone() = PushNotifier.cancel(context, tag)

  private fun posted(json: String): Notification {
    PushNotifier.post(context, JSONObject(json))
    val until = SystemClock.uptimeMillis() + 5_000
    while (SystemClock.uptimeMillis() < until) {
      manager.activeNotifications.firstOrNull { it.tag == tag }?.let { return it.notification }
      SystemClock.sleep(50)
    }
    throw AssertionError("the notification was not posted")
  }

  @Test
  fun whatIsLeftForALockedScreenSaysThatSomethingArrivedAndNothingOfWhat() {
    val shown = posted(
      """{"tag":"$tag","group":"session-7","title":"Ada wants to run a command","subtitle":"alpha",
         "body":"rm secret-report.txt","category":"approval","user_info":{"session":"s1"},
         "actions":[{"id":"approve","label":"Approve"},{"id":"deny","label":"Deny"}]}"""
    )
    assertEquals(Notification.VISIBILITY_PRIVATE, shown.visibility)
    assertEquals("rm secret-report.txt", shown.extras.getString(Notification.EXTRA_TEXT))
    assertEquals(2, shown.actions.size)

    val outside = shown.publicVersion
    assertNotNull("nothing is said on a locked screen", outside)
    assertEquals("keeper", outside.extras.getString(Notification.EXTRA_TITLE))
    assertEquals("Open keeper to see what arrived.", outside.extras.getString(Notification.EXTRA_TEXT))
    assertNull("an action would say what is asked", outside.actions)
    assertNull(outside.contentIntent)
    val all = outside.extras.keySet().joinToString { "$it=${outside.extras.get(it)}" }
    for (word in listOf("Ada", "secret", "alpha", "session-7")) assertFalse(all, all.contains(word))
  }
}
