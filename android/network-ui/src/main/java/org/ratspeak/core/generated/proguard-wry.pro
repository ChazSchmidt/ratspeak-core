# THIS FILE IS AUTO-GENERATED. DO NOT MODIFY!!

# Copyright 2020-2023 Tauri Programme within The Commons Conservancy
# SPDX-License-Identifier: Apache-2.0
# SPDX-License-Identifier: MIT

-keep class org.ratspeak.core.* {
  native <methods>;
}

-keep class org.ratspeak.core.WryActivity {
  public <init>(...);

  void setWebView(org.ratspeak.core.RustWebView);
  void onWebViewReady(android.webkit.WebView);
  java.lang.Class getAppClass(...);
  int getId();
  java.lang.String getVersion();
  int startActivity(...);
}

-keep class org.ratspeak.core.Ipc {
  public <init>(...);

  @android.webkit.JavascriptInterface public <methods>;
}

-keep class org.ratspeak.core.RustWebView {
  public <init>(...);

  void loadUrlMainThread(...);
  void loadHTMLMainThread(...);
  void evalScript(...);
}

-keep class org.ratspeak.core.RustWebChromeClient,org.ratspeak.core.RustWebViewClient {
  public <init>(...);
}
