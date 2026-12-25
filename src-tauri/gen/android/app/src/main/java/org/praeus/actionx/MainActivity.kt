package org.praeus.actionx

import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)

    // The app is drawn behind the system bars, so keep the page clear of them, of
    // camera cutouts and of the keyboard. Done here because `safe-area-inset-*` in
    // CSS leaves out the bars in older versions of WebView.
    val content = findViewById<View>(android.R.id.content)
    val types = WindowInsetsCompat.Type.systemBars() or
      WindowInsetsCompat.Type.displayCutout() or
      WindowInsetsCompat.Type.ime()
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val covered = insets.getInsets(types)
      view.setPadding(covered.left, covered.top, covered.right, covered.bottom)
      // Tell the page that nothing is covered any more. Consuming the insets instead
      // would keep it from hearing about changes.
      WindowInsetsCompat.Builder(insets).setInsets(types, Insets.NONE).build()
    }
  }
}
