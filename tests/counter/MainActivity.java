package org.example.mobilercounter;

import android.app.Activity;
import android.os.Bundle;
import android.view.View;
import android.widget.Button;
import android.graphics.Color;

public class MainActivity extends Activity implements View.OnClickListener {
    private int count = 0;
    private Button counter;
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        counter = new Button(this);
        counter.setTextSize(32);
        counter.setAllCaps(false);
        counter.setTextColor(Color.WHITE);
        counter.setOnClickListener(this);
        setContentView(counter);
        draw();
    }
    private void draw() {
        counter.setText("Count " + count);
        counter.setBackgroundColor(Color.rgb(25, count == 0 ? 50 : 125, 110));
    }
    @Override public void onClick(View view) {
        ++count;
        draw();
    }
}
