package work.kirjanpito.kuitti

import android.os.Bundle
import androidx.activity.enableEdgeToEdge
import work.kirjanpito.share.SharePlugin

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    SharePlugin.registerCameraLauncher(this)
  }
}
