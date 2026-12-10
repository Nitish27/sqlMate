#[cfg(test)]
mod tests {
    use super::validate_select;

    #[test]
    fn supports_tsql_select_syntax() {
        for sql in [
            "SELECT TOP (10) [order] FROM dbo.[order.items];",
            "-- report\nWITH sales AS (SELECT id FROM dbo.orders) SELECT id FROM sales;",
            "SELECT N'words like update and into; are text' AS [delete]",
            "SELECT [id] FROM [sales].[orders] ORDER BY [id] OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY",
        ] {
            assert!(validate_select(sql).is_ok(), "{sql}");
        }
    }

    #[test]
    fn rejects_non_read_statements_and_side_effects() {
        for sql in [
            "UPDATE dbo.orders SET id=1",
            "EXEC dbo.UpdateReport",
            "SELECT 1; SELECT 2",
            "SELECT 1\nGO\nSELECT 2",
            "SELECT id INTO dbo.copy FROM dbo.orders",
            "SELECT NEXT VALUE FOR dbo.counter",
            "SELECT * FROM OPENROWSET(BULK 'example', SINGLE_CLOB) AS t",
            "SELECT id FROM dbo.orders WITH (UPDLOCK)",
            "SELECT id FROM other_db.dbo.orders",
            "SELECT other_db.dbo.report_title()",
        ] {
            assert!(validate_select(sql).is_err(), "{sql}");
        }
    }
}
use sqlparser::{
    ast::{visit_expressions, visit_relations, Expr, SetExpr, Statement},
    dialect::MsSqlDialect,
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};
use std::ops::ControlFlow;

pub fn validate_select(sql: &str) -> Result<(), String> {
    const READ_ONLY: &str = "SQL Server preview runs one read-only SELECT at a time";
    if sql.len() > 64 * 1024 {
        return Err("SQL Server preview accepts queries up to 64 KiB".into());
    }
    let dialect = MsSqlDialect {};
    let tokens: Vec<_> = Tokenizer::new(&dialect, sql)
        .tokenize()
        .map_err(|_| READ_ONLY.to_string())?
        .into_iter()
        .filter(|token| !matches!(token, Token::Whitespace(_)))
        .collect();
    if tokens.windows(2).any(|pair| {
        matches!((&pair[0], &pair[1]),
        (Token::Word(a), Token::Word(b)) if a.quote_style.is_none() && b.quote_style.is_none()
            && a.value.eq_ignore_ascii_case("NEXT") && b.value.eq_ignore_ascii_case("VALUE"))
    }) {
        return Err("SQL Server preview does not advance sequences".into());
    }
    for token in &tokens {
        if let Token::Word(word) = token {
            let value = word.value.to_ascii_uppercase();
            if matches!(
                value.as_str(),
                "OPENROWSET" | "OPENQUERY" | "OPENDATASOURCE" | "OPENXML"
            ) || (word.quote_style.is_none()
                && (value.starts_with('@')
                    || matches!(
                        value.as_str(),
                        "INTO"
                            | "INSERT"
                            | "UPDATE"
                            | "DELETE"
                            | "MERGE"
                            | "EXEC"
                            | "EXECUTE"
                            | "GO"
                            | "UPDLOCK"
                            | "XLOCK"
                            | "TABLOCKX"
                            | "OPTION"
                    )))
            {
                return Err("SQL Server preview blocks writes, external data sources, variables and unsafe query hints".into());
            }
        }
    }
    let statements = Parser::new(&dialect)
        .with_recursion_limit(50)
        .with_tokens(tokens)
        .parse_statements()
        .map_err(|_| READ_ONLY.to_string())?;
    let [Statement::Query(query)] = statements.as_slice() else {
        return Err(READ_ONLY.into());
    };
    if !matches!(
        query.body.as_ref(),
        SetExpr::Select(_) | SetExpr::SetOperation { .. } | SetExpr::Query(_)
    ) || !query.locks.is_empty()
    {
        return Err(READ_ONLY.into());
    }
    if visit_relations(&statements, |name| {
        if name.0.len() > 2 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
        || visit_expressions(&statements, |expr| {
            if matches!(expr, Expr::Function(function) if function.name.0.len() > 2) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
    {
        return Err("SQL Server preview only queries objects in the connected database".into());
    }
    Ok(())
}
